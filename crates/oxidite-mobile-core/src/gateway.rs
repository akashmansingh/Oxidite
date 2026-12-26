//! Mobile gateway REST bridge: pairing, endpoint racing, and the `/api/v1/*`
//! calls the mobile UI needs (sessions, shell profiles, Git, attachments,
//! completion), plus session attach/create.
//!
//! Every blocking entry point runs on the [`BridgeRuntime`] worker thread, so a
//! listener callback may safely call back into the gateway without deadlocking
//! or panicking inside a Tokio worker.

use std::future::Future;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use oxidite_client::{
    EndpointProfile, RestClient, SelectedEndpoint, SessionClientConfig, SessionClientHandle,
    SessionTarget, TlsPolicy,
};
use oxidite_proto::{
    AttachMode, AuthSpec, BackendSpec, Multiplexer, SessionId, ShellProfileInfo, TermSize,
};

use crate::direct::{self, RACE_TIMEOUT};
use crate::session::{self, MobileSessionHandle, MobileSessionListener};
use crate::types::{FfiSessionState, FfiTransport};
use crate::{BridgeRuntime, MobileError};

/// REST call budget: the gateway is expected to answer within this window.
const REST_TIMEOUT: Duration = Duration::from_secs(30);

/// A reachable gateway endpoint returned by a race.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiEndpoint {
    pub kind: FfiTransport,
    pub base_url: String,
    pub rtt_ms: u64,
}

impl From<SelectedEndpoint> for FfiEndpoint {
    fn from(s: SelectedEndpoint) -> Self {
        Self {
            kind: s.candidate.kind.into(),
            base_url: s.candidate.base_url,
            rtt_ms: u64::try_from(s.rtt.as_millis()).unwrap_or(u64::MAX),
        }
    }
}

/// Session summary shown in the sessions drawer.
#[derive(Debug, Clone, uniffi::Record)]
pub struct SessionFfi {
    pub id: String,
    pub state: FfiSessionState,
    pub label: Option<String>,
    pub cwd: Option<String>,
    pub active_agent: Option<String>,
    pub shell_kind: Option<String>,
    pub owner_node_id: Option<String>,
    /// Whether the session lives on this gateway node (vs. proxied from another node).
    pub is_local: bool,
}

impl From<oxidite_client::SessionRecord> for SessionFfi {
    fn from(r: oxidite_client::SessionRecord) -> Self {
        // The server sends `state` as free JSON so it can evolve independently.
        // An unreadable state renders as the indeterminate `Starting` badge
        // rather than crashing the UI.
        let state = serde_json::from_value::<oxidite_proto::SessionState>(r.state)
            .map(Into::into)
            .unwrap_or(FfiSessionState::Starting);
        Self {
            id: r.id,
            state,
            label: r.label,
            cwd: r.cwd,
            active_agent: r.active_agent,
            shell_kind: r.shell_kind,
            owner_node_id: r.owner_node_id,
            is_local: r.is_local.unwrap_or(true),
        }
    }
}

/// A shell profile entry for the new-session sheet.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ShellProfileFfi {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub shortcut: Option<String>,
    pub is_default: bool,
}

impl From<ShellProfileInfo> for ShellProfileFfi {
    fn from(p: ShellProfileInfo) -> Self {
        Self {
            id: p.id,
            label: p.label,
            kind: p.kind,
            shortcut: p.shortcut,
            is_default: p.is_default,
        }
    }
}

/// Git working-tree summary for the Git sheet.
#[derive(Debug, Clone, uniffi::Record)]
pub struct GitChangesFfi {
    pub is_repo: bool,
    pub folder: Option<String>,
    pub branch: String,
    pub ahead: u32,
    pub behind: u32,
    pub files: Vec<GitFileFfi>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct GitFileFfi {
    pub path: String,
    pub add: u32,
    pub del: u32,
    pub staged: bool,
}

impl From<oxidite_client::GitChangesResponse> for GitChangesFfi {
    fn from(g: oxidite_client::GitChangesResponse) -> Self {
        Self {
            is_repo: g.is_repo,
            folder: g.folder,
            branch: g.branch,
            ahead: g.ahead,
            behind: g.behind,
            files: g
                .files
                .into_iter()
                .map(|f| GitFileFfi {
                    path: f.path,
                    add: f.add,
                    del: f.del,
                    staged: f.staged,
                })
                .collect(),
        }
    }
}

/// Uploaded attachment reference.
#[derive(Debug, Clone, uniffi::Record)]
pub struct AttachmentFfi {
    pub path: String,
    pub filename: String,
    pub size: u32,
    pub mime: String,
}

impl From<oxidite_client::AttachmentUploadResponse> for AttachmentFfi {
    fn from(a: oxidite_client::AttachmentUploadResponse) -> Self {
        Self {
            path: a.path,
            filename: a.filename,
            size: u32::try_from(a.size).unwrap_or(u32::MAX),
            mime: a.mime,
        }
    }
}

/// Shell line-completion result for the Composer.
#[derive(Debug, Clone, uniffi::Record)]
pub struct CompleteFfi {
    pub replace_start: u32,
    pub replace_end: u32,
    pub candidates: Vec<CompletionItemFfi>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct CompletionItemFfi {
    pub value: String,
    pub display: String,
    pub kind: String,
}

impl From<oxidite_client::CompleteResponse> for CompleteFfi {
    fn from(c: oxidite_client::CompleteResponse) -> Self {
        Self {
            replace_start: u32::try_from(c.replace_start).unwrap_or(u32::MAX),
            replace_end: u32::try_from(c.replace_end).unwrap_or(u32::MAX),
            candidates: c
                .candidates
                .into_iter()
                .map(|i| CompletionItemFfi {
                    value: i.value,
                    display: i.display,
                    kind: i.kind,
                })
                .collect(),
        }
    }
}

/// Backend choice for a new session.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiBackendSpec {
    LocalPty {
        shell: Option<String>,
        cwd: Option<String>,
    },
    Ssh {
        host: String,
        port: u16,
        user: String,
        auth: FfiAuthSpec,
        use_tmux: bool,
    },
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiAuthSpec {
    Password {
        password: String,
    },
    PublicKey {
        key_path: String,
        passphrase: Option<String>,
    },
    Interactive,
}

impl From<FfiBackendSpec> for BackendSpec {
    fn from(b: FfiBackendSpec) -> Self {
        match b {
            FfiBackendSpec::LocalPty { shell, cwd } => Self::LocalPty { shell, cwd },
            FfiBackendSpec::Ssh {
                host,
                port,
                user,
                auth,
                use_tmux,
            } => Self::Ssh {
                host,
                port,
                user,
                auth: match auth {
                    FfiAuthSpec::Password { password } => AuthSpec::Password(password),
                    FfiAuthSpec::PublicKey {
                        key_path,
                        passphrase,
                    } => AuthSpec::PublicKey {
                        key_path,
                        passphrase,
                    },
                    FfiAuthSpec::Interactive => AuthSpec::Interactive,
                },
                multiplexer: if use_tmux {
                    Multiplexer::Tmux
                } else {
                    Multiplexer::None
                },
            },
        }
    }
}

/// Options for attaching to an existing session.
#[derive(Debug, Clone, uniffi::Record)]
pub struct AttachOptions {
    pub session_id: String,
    /// `true` joins as read-only viewer; `false` requests the single writer role.
    pub viewer: bool,
    pub rows: u16,
    pub cols: u16,
    /// Display metadata (from `list_sessions`) surfaced in snapshots.
    pub shell_kind: Option<String>,
    pub active_agent: Option<String>,
}

/// Options for creating a new session.
#[derive(Debug, Clone, uniffi::Record)]
pub struct CreateOptions {
    pub backend: FfiBackendSpec,
    pub rows: u16,
    pub cols: u16,
}

/// Result of a successful single-use grant exchange.
#[derive(Clone, uniffi::Record)]
pub struct PairingResult {
    /// Connected gateway client. Kotlin still needs [`PairingResult::token`] for
    /// its own persistence, so store it in the platform keystore before use.
    pub client: Arc<MobileGatewayClient>,
    /// Bearer token. Must be stored exclusively in the platform keystore —
    /// never in plaintext preferences or logs.
    pub token: String,
    pub device_id: String,
    pub gateway_id: String,
    /// Formatted `sha256:<hex>` pin for display in the pairing UI.
    pub cert_sha256: Option<String>,
    pub base_url: String,
}

/// Exchange a scanned pairing payload for a device token and a connected client.
///
/// Flow: parse payload -> race endpoints (Happy Eyeballs) -> `POST
/// /api/v1/devices/enroll` with the single-use grant -> hand back a client
/// preloaded with the winning endpoint.
#[uniffi::export]
pub fn pair_with_qr(
    payload: String,
    device_label: String,
    replace_device_id: Option<String>,
    timeout_ms: u32,
) -> Result<PairingResult, MobileError> {
    let plan = direct::parse_pairing_payload(&payload)?;
    let bridge = BridgeRuntime::new()?;
    let timeout = Duration::from_millis(u64::from(timeout_ms).clamp(250, 30_000));

    let profile = plan.profile.clone();
    let selected = bridge
        .run(async move { direct::race_profile(&profile, timeout).await })
        .and_then(|res| res)?;

    let rest = RestClient::new(
        selected.base_url.as_str(),
        plan.profile.tls_policy.clone(),
        None,
    )?;
    let grant = plan.grant.clone();
    let enrolled = bridge
        .run(async move {
            rest.enroll_device(&grant, &device_label, replace_device_id.as_deref())
                .await
                .map_err(MobileError::from)
        })
        .and_then(|res| res)?;

    let cert_sha256 = match plan.profile.tls_policy {
        TlsPolicy::PinnedCertSha256(pin) => Some(oxidite_client::format_cert_pin(&pin)),
        TlsPolicy::Plain => None,
    };
    let gateway_id = plan.profile.gateway_id.clone();
    let base_url = selected.candidate.base_url.clone();
    let token = enrolled.token.clone();
    let client = Arc::new(MobileGatewayClient {
        bridge,
        profile: plan.profile,
        token,
        active: Arc::new(RwLock::new(Some(selected))),
    });

    Ok(PairingResult {
        client,
        token: enrolled.token,
        device_id: enrolled.device_id,
        gateway_id,
        cert_sha256,
        base_url,
    })
}

/// Connected client for one paired gateway.
///
/// Holds the endpoint profile and bearer token in memory only; persistence is
/// the platform layer's job (keystore for the token, ordinary preferences for
/// [`MobileGatewayClient::paired_profile_json`]).
#[derive(uniffi::Object)]
pub struct MobileGatewayClient {
    bridge: Arc<BridgeRuntime>,
    profile: EndpointProfile,
    /// Bearer token. Never logged, never formatted into errors.
    token: String,
    /// Winning endpoint of the last successful race; `None` forces a re-race.
    active: Arc<RwLock<Option<SelectedEndpoint>>>,
}

#[uniffi::export]
impl MobileGatewayClient {
    /// Restores a client from a previously paired profile JSON (no network I/O).
    #[uniffi::constructor]
    pub fn from_paired(profile_json: String, token: String) -> Result<Arc<Self>, MobileError> {
        if token.trim().is_empty() {
            return Err(MobileError::InvalidArgument("empty token".into()));
        }
        let profile = direct::parse_paired_profile(&profile_json)?;
        Ok(Arc::new(Self {
            bridge: BridgeRuntime::new()?,
            profile,
            token,
            active: Arc::new(RwLock::new(None)),
        }))
    }

    /// Connects to a single known endpoint (USB ADB fallback: `127.0.0.1:<port>`).
    ///
    /// `cert_sha256` is mandatory for `https` and must be absent for `http`.
    #[uniffi::constructor]
    pub fn new(
        base_url: String,
        cert_sha256: Option<String>,
        token: String,
        gateway_id: String,
    ) -> Result<Arc<Self>, MobileError> {
        if token.trim().is_empty() {
            return Err(MobileError::InvalidArgument("empty token".into()));
        }
        let url = url::Url::parse(base_url.trim_end_matches('/'))
            .map_err(|e| MobileError::InvalidPayload(format!("bad base URL: {e}")))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(MobileError::InvalidPayload(format!(
                "unsupported scheme '{}'",
                url.scheme()
            )));
        }
        let tls_policy = match (&cert_sha256, url.scheme()) {
            (Some(pin), "https") => {
                TlsPolicy::PinnedCertSha256(oxidite_client::parse_sha256_pin(pin)?)
            }
            (Some(_), _) => {
                return Err(MobileError::InvalidArgument(
                    "certificate pin requires an https endpoint".into(),
                ));
            }
            (None, "https") => return Err(MobileError::MissingCertPin),
            (None, _) => TlsPolicy::Plain,
        };
        let kind = direct::infer_transport(&url);
        let candidate = oxidite_client::EndpointCandidate::new(kind, url.as_str());
        Ok(Arc::new(Self {
            bridge: BridgeRuntime::new()?,
            profile: EndpointProfile {
                gateway_id,
                candidates: vec![candidate],
                tls_policy,
            },
            token,
            active: Arc::new(RwLock::new(None)),
        }))
    }

    /// Non-secret paired profile JSON for local persistence.
    pub fn paired_profile_json(&self) -> Result<String, MobileError> {
        direct::encode_paired_profile(&self.profile)
    }

    pub fn gateway_id(&self) -> String {
        self.profile.gateway_id.clone()
    }

    /// Base URL of the active endpoint, or of the first candidate before a race.
    pub fn base_url(&self) -> String {
        self.active
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|s| s.candidate.base_url.clone())
            .or_else(|| self.profile.candidates.first().map(|c| c.base_url.clone()))
            .unwrap_or_default()
    }

    pub fn cert_sha256(&self) -> Option<String> {
        match self.profile.tls_policy {
            TlsPolicy::PinnedCertSha256(pin) => Some(oxidite_client::format_cert_pin(&pin)),
            TlsPolicy::Plain => None,
        }
    }

    /// Re-races all transport candidates and caches the winner.
    ///
    /// Call on app resume (`ON_RESUME`) so a USB-unplug or Wi-Fi handoff
    /// reattaches through the fastest live transport.
    pub fn race_and_connect(&self, timeout_ms: u32) -> Result<FfiEndpoint, MobileError> {
        self.race_selected(timeout_ms).map(Into::into)
    }

    /// Drops the cached endpoint so the next call re-races (transport handoff).
    pub fn invalidate(&self) {
        *self.active.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn list_sessions(&self) -> Result<Vec<SessionFfi>, MobileError> {
        self.rest_call(|rest| async move { rest.list_sessions().await })
            .map(|v| v.into_iter().map(SessionFfi::from).collect())
    }

    pub fn list_shell_profiles(&self) -> Result<Vec<ShellProfileFfi>, MobileError> {
        self.rest_call(|rest| async move { rest.list_shell_profiles().await })
            .map(|v| v.into_iter().map(ShellProfileFfi::from).collect())
    }

    pub fn list_git_changes(&self, session_id: String) -> Result<GitChangesFfi, MobileError> {
        self.rest_call(move |rest| {
            let sid = session_id.clone();
            async move { rest.git_changes(&sid).await }
        })
        .map(Into::into)
    }

    pub fn get_git_diff(
        &self,
        session_id: String,
        file_path: String,
    ) -> Result<String, MobileError> {
        self.rest_call(move |rest| {
            let sid = session_id.clone();
            let path = file_path.clone();
            async move { rest.git_diff(&sid, &path).await }
        })
    }

    /// Stages every changed file of the session's repository.
    pub fn stage_all(&self, session_id: String) -> Result<(), MobileError> {
        let changes = self.list_git_changes(session_id.clone())?;
        if !changes.is_repo || changes.files.is_empty() {
            return Ok(());
        }
        let paths: Vec<String> = changes.files.into_iter().map(|f| f.path).collect();
        self.rest_call(move |rest| {
            let sid = session_id.clone();
            let paths = paths.clone();
            async move { rest.git_stage(&sid, &paths, true).await }
        })?;
        Ok(())
    }

    /// Commits staged changes. `mode` mirrors the server API (`all`/`staged`/`patch`).
    pub fn commit(
        &self,
        session_id: String,
        message: String,
        mode: String,
    ) -> Result<(), MobileError> {
        self.rest_call(move |rest| {
            let sid = session_id.clone();
            let msg = message.clone();
            let m = mode.clone();
            async move { rest.git_commit(&sid, &msg, &m).await }
        })?;
        Ok(())
    }

    /// Uploads an attachment (max 25 MiB, enforced by `oxidite-client`).
    pub fn upload_attachment(
        &self,
        session_id: String,
        filename: String,
        bytes: Vec<u8>,
    ) -> Result<AttachmentFfi, MobileError> {
        self.rest_call(move |rest| {
            let sid = session_id.clone();
            let name = filename.clone();
            let body = bytes.clone();
            async move { rest.upload_attachment(&sid, &name, &body).await }
        })
        .map(Into::into)
    }

    /// Shell line completion for the Composer (`cursor` is a byte index into `line`).
    pub fn complete(
        &self,
        session_id: String,
        line: String,
        cursor: u32,
    ) -> Result<CompleteFfi, MobileError> {
        let cursor_usize = usize::try_from(cursor).unwrap_or(usize::MAX);
        self.rest_call(move |rest| {
            let sid = session_id.clone();
            let ln = line.clone();
            async move { rest.complete(&sid, &ln, cursor_usize).await }
        })
        .map(Into::into)
    }

    /// Attaches to an existing session and starts its event pump.
    pub fn attach_session(
        &self,
        opts: AttachOptions,
        listener: Arc<dyn MobileSessionListener>,
    ) -> Result<Arc<MobileSessionHandle>, MobileError> {
        let session_id = SessionId::parse_str(opts.session_id.trim())
            .map_err(|_| MobileError::InvalidArgument("invalid session id".into()))?;
        let size = checked_size(opts.rows, opts.cols)?;
        let mode = if opts.viewer {
            AttachMode::Viewer
        } else {
            AttachMode::Writer
        };
        let target = SessionTarget::Attach {
            session_id,
            mode,
            last_offset: None,
        };
        self.spawn_session(target, size, opts.shell_kind, opts.active_agent, listener)
    }

    /// Creates a new session and starts its event pump.
    pub fn create_session(
        &self,
        opts: CreateOptions,
        listener: Arc<dyn MobileSessionListener>,
    ) -> Result<Arc<MobileSessionHandle>, MobileError> {
        let size = checked_size(opts.rows, opts.cols)?;
        let target = SessionTarget::Create {
            backend: opts.backend.into(),
            size,
        };
        self.spawn_session(target, size, None, None, listener)
    }
}

impl MobileGatewayClient {
    /// Races candidates, caches the winner, and returns the raw selection.
    fn race_selected(&self, timeout_ms: u32) -> Result<SelectedEndpoint, MobileError> {
        let timeout = Duration::from_millis(u64::from(timeout_ms).clamp(250, 30_000));
        let profile = self.profile.clone();
        let selected = self
            .bridge
            .run(async move { direct::race_profile(&profile, timeout).await })
            .and_then(|res| res)?;
        *self.active.write().unwrap_or_else(|e| e.into_inner()) = Some(selected.clone());
        Ok(selected)
    }

    /// Builds a REST client for the active endpoint, racing candidates first
    /// when none is cached yet.
    async fn build_rest(
        profile: &EndpointProfile,
        token: &str,
        active: &RwLock<Option<SelectedEndpoint>>,
    ) -> Result<RestClient, MobileError> {
        let cached = {
            // Scoped so the std guard never spans an await point.
            let guard = active.read().unwrap_or_else(|e| e.into_inner());
            guard.clone()
        };
        let selected = match cached {
            Some(s) => s,
            None => {
                let s = direct::race_profile(profile, RACE_TIMEOUT).await?;
                let mut guard = active.write().unwrap_or_else(|e| e.into_inner());
                *guard = Some(s.clone());
                s
            }
        };
        let rest = RestClient::new(
            selected.base_url.as_str(),
            profile.tls_policy.clone(),
            Some(token.to_string()),
        )?;
        Ok(rest.with_timeout(REST_TIMEOUT))
    }

    /// Runs one REST operation on the bridge worker, re-racing and retrying
    /// exactly once when the transport goes stale (USB unplugged, Wi-Fi moved,
    /// Tailscale asleep).
    fn rest_call<T, F, Fut>(&self, f: F) -> Result<T, MobileError>
    where
        T: Send + 'static,
        F: Fn(RestClient) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<T, oxidite_client::ClientError>> + Send + 'static,
    {
        let profile = self.profile.clone();
        let token = self.token.clone();
        let active = Arc::clone(&self.active);
        let fut = async move {
            let mut retried = false;
            loop {
                let rest = Self::build_rest(&profile, &token, &active).await?;
                match f(rest).await {
                    Ok(value) => return Ok(value),
                    Err(err)
                        if !retried
                            && matches!(
                                err,
                                oxidite_client::ClientError::Io(_)
                                    | oxidite_client::ClientError::Timeout
                            ) =>
                    {
                        // Stale transport: drop the cached endpoint, re-race, retry once.
                        let mut guard = active.write().unwrap_or_else(|e| e.into_inner());
                        *guard = None;
                        retried = true;
                    }
                    Err(err) => return Err(err.into()),
                }
            }
        };
        self.bridge.run(fut).and_then(|res| res)
    }

    /// Resolves the WebSocket endpoint (racing when needed) and spawns the
    /// session client plus its VT event pump.
    fn spawn_session(
        &self,
        target: SessionTarget,
        size: TermSize,
        shell_kind: Option<String>,
        active_agent: Option<String>,
        listener: Arc<dyn MobileSessionListener>,
    ) -> Result<Arc<MobileSessionHandle>, MobileError> {
        let cached = self
            .active
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let selected = match cached {
            Some(s) => s,
            None => self.race_selected(RACE_TIMEOUT.as_millis() as u32)?,
        };
        let config = SessionClientConfig::from_base_url(
            &selected.base_url,
            self.profile.tls_policy.clone(),
            self.token.clone(),
            target,
            size,
        )?;
        let (handle, event_rx) = self
            .bridge
            .run(async move { SessionClientHandle::spawn(config) })?;
        Ok(session::start_session(
            self.bridge.clone(),
            handle,
            event_rx,
            size,
            shell_kind,
            active_agent,
            listener,
        ))
    }
}

/// Validates terminal dimensions against the protocol's hard bounds.
fn checked_size(rows: u16, cols: u16) -> Result<TermSize, MobileError> {
    if rows == 0 || cols == 0 {
        return Err(MobileError::InvalidArgument(
            "rows and cols must be non-zero".into(),
        ));
    }
    if rows > oxidite_vt::grid::MAX_GRID_ROWS as u16
        || cols > oxidite_vt::grid::MAX_GRID_COLS as u16
    {
        return Err(MobileError::InvalidArgument(format!(
            "size {cols}x{rows} exceeds {}x{}",
            oxidite_vt::grid::MAX_GRID_COLS,
            oxidite_vt::grid::MAX_GRID_ROWS
        )));
    }
    Ok(TermSize { rows, cols })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxidite_client::TransportKind;

    /// FFI backend spec maps onto the wire `BackendSpec`, including tmux and
    /// auth variants.
    #[test]
    fn backend_specs_convert_to_wire_types() {
        let local: BackendSpec = FfiBackendSpec::LocalPty {
            shell: Some("zsh".into()),
            cwd: Some("/tmp".into()),
        }
        .into();
        assert!(matches!(local, BackendSpec::LocalPty { .. }));

        let ssh: BackendSpec = FfiBackendSpec::Ssh {
            host: "box".into(),
            port: 22,
            user: "root".into(),
            auth: FfiAuthSpec::Password {
                password: "hunter2".into(),
            },
            use_tmux: true,
        }
        .into();
        let BackendSpec::Ssh {
            multiplexer,
            auth,
            port,
            ..
        } = ssh
        else {
            panic!("expected ssh backend");
        };
        assert!(matches!(multiplexer, Multiplexer::Tmux));
        assert!(matches!(auth, AuthSpec::Password(p) if p == "hunter2"));
        assert_eq!(port, 22);
    }

    /// Constructor validation: https without a pin is refused; a pin on plain
    /// http is refused; an empty token is refused.
    #[test]
    fn constructors_validate_transport_and_token() {
        let Err(err) = MobileGatewayClient::new(
            "https://192.168.1.10:8443".into(),
            None,
            "tok".into(),
            "gw".into(),
        ) else {
            panic!("expected https-without-pin to be rejected");
        };
        assert!(matches!(err, MobileError::MissingCertPin), "{err:?}");

        let Err(err) = MobileGatewayClient::new(
            "http://127.0.0.1:8787".into(),
            Some("a".repeat(64)),
            "tok".into(),
            "gw".into(),
        ) else {
            panic!("expected pin-on-plain-http to be rejected");
        };
        assert!(matches!(err, MobileError::InvalidArgument(_)), "{err:?}");

        let Err(err) = MobileGatewayClient::new(
            "http://127.0.0.1:8787".into(),
            None,
            "  ".into(),
            "gw".into(),
        ) else {
            panic!("expected empty token to be rejected");
        };
        assert!(matches!(err, MobileError::InvalidArgument(_)), "{err:?}");
    }

    /// Restored profiles round-trip through `paired_profile_json`.
    #[test]
    fn paired_profile_round_trips() {
        let client = MobileGatewayClient::new(
            "https://127.0.0.1:8443".into(),
            Some("b".repeat(64)),
            "tok".into(),
            "gw-9".into(),
        )
        .expect("constructs");
        let json = client.paired_profile_json().expect("encodes");
        let restored = MobileGatewayClient::from_paired(json, "tok2".into()).expect("restores");
        assert_eq!(restored.gateway_id(), "gw-9");
        assert_eq!(
            restored.cert_sha256(),
            Some(format!("sha256:{}", "b".repeat(64)))
        );
    }

    /// Size bounds match `oxidite-vt`'s hard limits.
    #[test]
    fn size_validation_matches_vt_bounds() {
        assert!(checked_size(24, 80).is_ok());
        assert!(checked_size(0, 80).is_err());
        assert!(checked_size(24, 0).is_err());
        assert!(checked_size(oxidite_vt::grid::MAX_GRID_ROWS as u16 + 1, 80).is_err());
        assert!(checked_size(24, oxidite_vt::grid::MAX_GRID_COLS as u16 + 1).is_err());
    }

    /// Transport kinds cross the FFI boundary losslessly.
    #[test]
    fn transport_kind_maps_to_ffi() {
        assert_eq!(
            FfiTransport::from(TransportKind::UsbAdb),
            FfiTransport::UsbAdb
        );
        assert_eq!(
            FfiTransport::from(TransportKind::Tailscale),
            FfiTransport::Tailscale
        );
    }
}
