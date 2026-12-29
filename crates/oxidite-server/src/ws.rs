//! WebSocket upgrade handler and per-connection session loop.

use axum::{
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt};
use oxidite_proto::{
    AttachMode, ClientMsg, ErrorCode, PROTOCOL_VERSION, ServerMsg, SessionId, SessionState,
    pack_server_msg, unpack_client_msg,
};
use oxidite_session::actor::ActorCmd;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

use crate::{
    AppState, api_error, auth, cleanup_killed_session, cluster, cluster_adoption,
    is_request_origin_allowed, lease_keeper, origin_policy_for,
    security::{self, AuditEvent, AuditLogger},
};

const WS_HELLO_TIMEOUT: Duration = Duration::from_secs(10);
static PRE_AUTH_WS_HANDSHAKES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(64);

pub(crate) async fn ws_handler(
    ws: WebSocketUpgrade,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    State(state): State<AppState>,
) -> Response {
    let peer_opt = peer.map(|c| c.0);
    let rl_key = security::rate_limit_key_for_peer(peer_opt, &headers, "ws");
    if !state.rate_limiter.check_limit(
        &rl_key,
        state.security.rate_limit_per_minute,
        Duration::from_secs(60),
    ) {
        AuditLogger::record(AuditEvent::SecurityViolation {
            reason: "Rate limit exceeded on WebSocket upgrade",
            remote_ip: &rl_key,
        });
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }

    if let Some(origin_hdr) = headers.get(header::ORIGIN) {
        let origin_opt = origin_hdr.to_str().ok();
        let allowed = origin_opt.is_some_and(|origin| {
            is_request_origin_allowed(
                &state.security,
                &origin_policy_for(&state),
                peer_opt,
                &headers,
                origin,
            )
        });
        if !allowed {
            AuditLogger::record(AuditEvent::SecurityViolation {
                reason: "Rejected WebSocket upgrade: unauthorized origin",
                remote_ip: origin_opt.unwrap_or("unknown"),
            });
            return StatusCode::FORBIDDEN.into_response();
        }
    }

    let Ok(handshake_permit) = PRE_AUTH_WS_HANDSHAKES.try_acquire() else {
        return api_error::ApiError::service_unavailable(
            "Too many concurrent WebSocket handshakes; retry shortly",
        )
        .into_response();
    };

    let max_ws_bytes = state.security.max_message_size.max(64 * 1024);
    ws.max_message_size(max_ws_bytes)
        .max_frame_size(max_ws_bytes)
        .on_upgrade(move |socket| handle_ws(socket, state, handshake_permit))
}

/// Tells the client its bridge to the owning node died. The short pause lets the forwarder flush the
/// error before the connection is torn down; the client then reconnects and resumes with `last_offset`.
async fn report_remote_loss(server_tx: &mpsc::Sender<ServerMsg>, node: &str) {
    let _ = server_tx
        .send(ServerMsg::Error {
            code: ErrorCode::BackendError,
            message: format!(
                "Lost the connection to node {node} hosting this session; reconnect to resume"
            ),
        })
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
}

async fn handle_ws(
    mut socket: WebSocket,
    state: AppState,
    handshake_permit: tokio::sync::SemaphorePermit<'static>,
) {
    let ws_start = std::time::Instant::now();
    // Handshake: Expect ClientMsg::Hello within WS_HELLO_TIMEOUT (prevents pre-auth Slowloris)
    let first_frame = tokio::time::timeout(WS_HELLO_TIMEOUT, socket.recv()).await;
    let (user_id, shared_access, active_share_token, device_id, is_cluster) = match first_frame {
        Err(_) => {
            let err = pack_server_msg(&ServerMsg::Error {
                code: ErrorCode::Unauthorized,
                message: "Handshake timed out waiting for Hello".into(),
            })
            .unwrap_or_default();
            let _ = socket.send(Message::Binary(err.into())).await;
            let _ = socket.close().await;
            return;
        }
        Ok(Some(Ok(Message::Binary(bin)))) => {
            if bin.len() > state.security.max_message_size {
                let err = pack_server_msg(&ServerMsg::Error {
                    code: ErrorCode::InvalidMessage,
                    message: "Hello frame exceeds maximum allowed size".into(),
                })
                .unwrap_or_default();
                let _ = socket.send(Message::Binary(err.into())).await;
                let _ = socket.close().await;
                return;
            }
            match unpack_client_msg(&bin) {
                Ok(ClientMsg::Hello {
                    protocol_version,
                    token,
                }) => {
                    if protocol_version != PROTOCOL_VERSION {
                        let err = pack_server_msg(&ServerMsg::Error {
                            code: ErrorCode::ProtocolMismatch,
                            message: format!(
                                "Version mismatch: expected {PROTOCOL_VERSION}, got {protocol_version}"
                            ),
                        })
                        .unwrap_or_default();
                        let _ = socket.send(Message::Binary(err.into())).await;
                        let _ = socket.close().await;
                        return;
                    }

                    // Authenticate token
                    if state
                        .cluster
                        .as_ref()
                        .is_some_and(|c| c.is_cluster_token(&token))
                    {
                        // A peer gateway routing a client's session-scoped traffic to this node.
                        ("cluster".to_string(), None, None, None, true)
                    } else if let Ok(principal) = state.devices.authenticate(&token).await {
                        let dev_id_str = principal.device_id.to_string();
                        AuditLogger::record(AuditEvent::DeviceAuthenticated {
                            device_id: &dev_id_str,
                            user: &principal.user_id,
                        });
                        (
                            principal.user_id,
                            None,
                            None,
                            Some(principal.device_id),
                            false,
                        )
                    } else if security::is_master_token(&token, &state.token) {
                        ("admin".to_string(), None, None, None, false)
                    } else if token.starts_with("share_") {
                        if let Some((sid, mode)) = state.shares.validate_share(&token) {
                            (
                                format!(
                                    "viewer_{}",
                                    token.chars().skip(6).take(8).collect::<String>()
                                ),
                                Some((sid, mode)),
                                Some(token.clone()),
                                None,
                                false,
                            )
                        } else {
                            let err = pack_server_msg(&ServerMsg::Error {
                                code: ErrorCode::Unauthorized,
                                message: "Share link expired or revoked".into(),
                            })
                            .unwrap_or_default();
                            let _ = socket.send(Message::Binary(err.into())).await;
                            let _ = socket.close().await;
                            return;
                        }
                    } else if let Some(uid) = state.auth.validate_token(&token) {
                        (uid, None, None, None, false)
                    } else {
                        let err = pack_server_msg(&ServerMsg::Error {
                            code: ErrorCode::Unauthorized,
                            message: "Invalid access token".into(),
                        })
                        .unwrap_or_default();
                        let _ = socket.send(Message::Binary(err.into())).await;
                        let _ = socket.close().await;
                        return;
                    }
                }
                _ => {
                    let _ = socket.close().await;
                    return;
                }
            }
        }
        Ok(_) => {
            let _ = socket.close().await;
            return;
        }
    };
    // Release pre-auth handshake slot immediately after authentication succeeds.
    drop(handshake_permit);
    let is_admin =
        shared_access.is_none() && state.auth.role_for_user_id(&user_id) == auth::UserRole::Admin;

    // Send Welcome
    let welcome = pack_server_msg(&ServerMsg::Welcome {
        server_version: env!("CARGO_PKG_VERSION").to_string(),
    })
    .unwrap_or_default();
    if socket.send(Message::Binary(welcome.into())).await.is_err() {
        return;
    }
    state
        .metrics
        .observe_websocket_handshake(ws_start.elapsed());

    let (mut ws_sink, mut ws_stream) = socket.split();

    // Client connection state
    let client_id = rand::random::<u64>();
    let (close_tx, mut close_rx) = mpsc::channel::<()>(1);
    if let Some(dev_id) = device_id {
        if !state
            .device_connections
            .register(dev_id, client_id, close_tx)
        {
            let _ = ws_sink.close().await;
            return;
        }
    }

    let mut current_session: Option<SessionId> = None;
    let mut current_mode = oxidite_proto::AttachMode::Writer;
    let mut current_tx: Option<mpsc::Sender<ActorCmd>> = None;
    let mut pending_ssh_sid: Option<SessionId> = None;
    let mut pending_ssh_req_id: Option<String> = None;
    let mut pending_create_reserved = false;
    let mut pending_ssh_adopt_meta: Option<(sqlx::PgPool, String, i64)> = None;
    // Set while this connection is bridged to a session hosted on another node.
    let mut remote: Option<cluster::RemoteLink> = None;
    let mut next_link_id: u64 = 0;
    let (remote_lost_tx, mut remote_lost_rx) = mpsc::channel::<u64>(4);
    let mut pending_ssh_meta: Option<(SessionId, String, u16, String, bool)> = None;
    let mut ssh_hostkey_reply: Option<oneshot::Sender<bool>> = None;
    let mut ssh_auth_reply: Option<oneshot::Sender<Vec<String>>> = None;
    let (ssh_prompt_tx, mut ssh_prompt_rx) = mpsc::channel::<oxidite_ssh::SshPrompt>(8);
    let (ssh_done_tx, mut ssh_done_rx) = mpsc::channel::<(
        SessionId,
        oxidite_proto::TermSize,
        std::result::Result<Box<dyn oxidite_session::Backend>, String>,
    )>(4);
    let (server_tx, mut server_rx) = mpsc::channel::<ServerMsg>(256);
    let (ping_tx, mut ping_rx) = mpsc::channel::<()>(4);

    // Forward messages & protocol pings from server to WebSocket client
    let forward_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                Some(msg) = server_rx.recv() => {
                    let bytes = pack_server_msg(&msg).unwrap_or_default();
                    if ws_sink.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                Some(()) = ping_rx.recv() => {
                    if ws_sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                        break;
                    }
                }
                else => break,
            }
        }
        let _ = ws_sink.close().await;
    });

    let mut session_forward_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut last_ws_pong = Instant::now();
    let mut ws_heartbeat = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(15),
        Duration::from_secs(15),
    );
    ws_heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut revalidate_interval = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(5),
        Duration::from_secs(5),
    );
    revalidate_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let shutdown_notify = crate::graceful_shutdown_notify().notified();
    tokio::pin!(shutdown_notify);

    loop {
        if crate::is_graceful_shutdown() {
            break;
        }
        let msg = tokio::select! {
            _ = &mut shutdown_notify => {
                break;
            }
            _ = close_rx.recv() => {
                break;
            }
            _ = ws_heartbeat.tick() => {
                if last_ws_pong.elapsed() >= Duration::from_secs(45) {
                    break;
                }
                let _ = ping_tx.try_send(());
                continue;
            }
            _ = revalidate_interval.tick() => {
                if let Some(ref share_tok) = active_share_token
                    && state.shares.validate_share(share_tok).is_none()
                {
                    let _ = server_tx
                        .send(ServerMsg::Error {
                            code: ErrorCode::Unauthorized,
                            message: "Share link expired or revoked".into(),
                        })
                        .await;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    break;
                }
                if let Some(dev_id) = device_id {
                    if state.device_connections.requires_revalidation(client_id, Duration::from_secs(30)) {
                        match state.devices.is_revoked(dev_id).await {
                            Ok(true) | Err(_) => {
                                state.device_connections.close_local(dev_id);
                                break;
                            }
                            Ok(false) => {
                                state.device_connections.mark_validated(client_id);
                            }
                        }
                    }
                }
                continue;
            }
            Some(lost_id) = remote_lost_rx.recv() => {
                if remote.as_ref().is_some_and(|link| link.id() == lost_id) {
                    let node = remote.take().map(|link| link.node().to_string()).unwrap_or_default();
                    report_remote_loss(&server_tx, &node).await;
                    break;
                }
                continue;
            }
            Some(prompt) = ssh_prompt_rx.recv() => {
                match prompt {
                    oxidite_ssh::SshPrompt::HostKey {
                        host,
                        fingerprint,
                        known,
                        reply,
                    } => {
                        ssh_hostkey_reply = Some(reply);
                        let _ = server_tx
                            .send(ServerMsg::HostKeyPrompt {
                                host,
                                fingerprint,
                                known,
                            })
                            .await;
                    }
                    oxidite_ssh::SshPrompt::Auth { prompts, reply } => {
                        ssh_auth_reply = Some(reply);
                        let _ = server_tx.send(ServerMsg::AuthPrompt { prompts }).await;
                    }
                }
                continue;
            }
            Some((sid, size, res)) = ssh_done_rx.recv() => {
                if pending_ssh_sid == Some(sid) {
                    pending_ssh_sid = None;
                    if pending_create_reserved {
                        state.auth.dec_pending_create(&user_id);
                        pending_create_reserved = false;
                    }
                    ssh_hostkey_reply = None;
                    ssh_auth_reply = None;
                    let adopt_meta = pending_ssh_adopt_meta.take();
                    // Telnet sessions share this path but have no SSH details.
                    let backend_kind =
                        if pending_ssh_meta.as_ref().is_some_and(|(msid, ..)| *msid == sid) {
                            "ssh"
                        } else {
                            "telnet"
                        };
                    match res {
                        Ok(backend) => {
                            if let Some((pg, adopt_node, epoch)) = adopt_meta {
                                pending_ssh_meta.take();
                                let _ = cluster_adoption::finalize_adoption(
                                    &pg,
                                    &sid.to_string(),
                                    &adopt_node,
                                    epoch,
                                )
                                .await;
                                state.manager.create_with_backend(sid, size, backend);
                                let _ = state
                                    .directory
                                    .claim(
                                        sid,
                                        state.node_id.clone(),
                                        lease_keeper::SESSION_LEASE_TTL,
                                    )
                                    .await;
                                state.auth.set_session_owner(sid, &user_id);
                                if let Some(prev_link) = remote.take() {
                                    prev_link.close().await;
                                }
                                if let Some(prev_fwd) = session_forward_task.take() {
                                    prev_fwd.abort();
                                }
                                if let Some(handle) = state.manager.get(sid) {
                                    current_session = Some(sid);
                                    current_mode = oxidite_proto::AttachMode::Writer;
                                    current_tx = Some(handle.tx.clone());
                                    if !attach_local_session(
                                        sid,
                                        None,
                                        oxidite_proto::AttachMode::Writer,
                                        client_id,
                                        &user_id,
                                        &handle.tx,
                                        &server_tx,
                                        &mut session_forward_task,
                                    )
                                    .await
                                    {
                                        break;
                                    }
                                }
                            } else {
                                state.manager.create_with_backend(sid, size, backend);
                                if let Some(req_id) = pending_ssh_req_id.take() {
                                    state
                                        .manager
                                        .record_create_request(user_id.clone(), req_id, sid);
                                }
                                let _ = state
                                    .directory
                                    .claim(
                                        sid,
                                        state.node_id.clone(),
                                        lease_keeper::SESSION_LEASE_TTL,
                                    )
                                    .await;
                                state.auth.set_session_owner(sid, &user_id);
                                if let Some(pg_pool) = state.devices.pg_pool() {
                                    let ssh_meta = pending_ssh_meta
                                        .take()
                                        .filter(|(msid, ..)| *msid == sid);
                                    if let Some((_, host, port, user, uses_tmux)) = ssh_meta {
                                        let tmux_name = format!("oxidite-{sid}");
                                        let _ = cluster_adoption::register_session(
                                            pg_pool,
                                            &sid.to_string(),
                                            &state.node_id,
                                            &user_id,
                                            uses_tmux,
                                            Some(&host),
                                            Some(port),
                                            Some(&user),
                                            uses_tmux.then_some(tmux_name.as_str()),
                                            None,
                                        )
                                        .await;
                                    }
                                }
                                AuditLogger::record(AuditEvent::SessionCreated {
                                    session_id: &sid.to_string(),
                                    backend_kind,
                                    user: &user_id,
                                });
                                current_session = Some(sid);
                                if !send_ws_control(&server_tx, ServerMsg::Created { session: sid })
                                    .await
                                {
                                    break;
                                }
                            }
                        }
                        Err(message) => {
                            pending_ssh_req_id = None;
                            pending_ssh_meta.take();
                            if let Some((pg, adopt_node, epoch)) = adopt_meta {
                                let _ = cluster_adoption::mark_session_exited_fenced(
                                    &pg,
                                    &sid.to_string(),
                                    &adopt_node,
                                    epoch,
                                )
                                .await;
                            }
                            if !send_ws_control(
                                &server_tx,
                                ServerMsg::Error {
                                    code: ErrorCode::BackendError,
                                    message,
                                },
                            )
                            .await
                            {
                                break;
                            }
                        }
                    }
                } else if let Ok(mut superseded) = res {
                    let _ = superseded.kill().await;
                }
                continue;
            }
            res = ws_stream.next() => {
                match res {
                    Some(Ok(m)) => {
                        last_ws_pong = Instant::now();
                        m
                    }
                    _ => break,
                }
            }
        };

        let bytes = match msg {
            Message::Binary(b) => b,
            Message::Close(_) => break,
            _ => continue,
        };

        if bytes.len() > state.security.max_message_size {
            let _ = server_tx
                .send(ServerMsg::Error {
                    code: ErrorCode::InvalidMessage,
                    message: "Message exceeds maximum allowed size".into(),
                })
                .await;
            continue;
        }

        let client_msg = match unpack_client_msg(&bytes) {
            Ok(m) => m,
            Err(e) => {
                let _ = server_tx
                    .send(ServerMsg::Error {
                        code: ErrorCode::InvalidMessage,
                        message: e.to_string(),
                    })
                    .await;
                continue;
            }
        };

        let (create_request_id, client_msg) = match client_msg {
            ClientMsg::CreateWithId {
                request_id,
                backend,
                size,
            } => (Some(request_id), ClientMsg::Create { backend, size }),
            other => (None, other),
        };

        if is_cluster
            && matches!(
                client_msg,
                ClientMsg::Create { .. }
                    | ClientMsg::HostKeyDecision { .. }
                    | ClientMsg::AuthResponse { .. }
            )
        {
            let _ = server_tx
                .send(ServerMsg::Error {
                    code: ErrorCode::Unauthorized,
                    message: "Cluster connections cannot create sessions or answer prompts".into(),
                })
                .await;
            continue;
        }

        // Enforce read-only Viewer share-link immutability BEFORE remote bridging or local dispatch
        // so a viewer share token can never escalate via TakeoverWriter, send Input, Resize, or Kill.
        if matches!(shared_access, Some((_, AttachMode::Viewer)))
            && matches!(
                client_msg,
                ClientMsg::TakeoverWriter
                    | ClientMsg::Input(_)
                    | ClientMsg::Resize(_)
                    | ClientMsg::Kill
                    | ClientMsg::Create { .. }
                    | ClientMsg::HostKeyDecision { .. }
                    | ClientMsg::AuthResponse { .. }
            )
        {
            let _ = server_tx
                .send(ServerMsg::Error {
                    code: ErrorCode::Unauthorized,
                    message:
                        "Read-only share link cannot modify or take write control of this session"
                            .into(),
                })
                .await;
            continue;
        }

        // Any share token (viewer or writer) is scoped to one session and cannot create sessions or answer SSH prompts.
        if shared_access.is_some()
            && matches!(
                client_msg,
                ClientMsg::HostKeyDecision { .. }
                    | ClientMsg::AuthResponse { .. }
                    | ClientMsg::Kill
            )
        {
            let _ = server_tx
                .send(ServerMsg::Error {
                    code: ErrorCode::Unauthorized,
                    message: "Share tokens cannot terminate sessions or answer host prompts".into(),
                })
                .await;
            continue;
        }

        // Bridged to a session on another node: session-scoped messages go to its owner.
        if let Some(link) = remote.as_ref() {
            if let ClientMsg::Resize(size) = client_msg {
                if current_mode == oxidite_proto::AttachMode::Viewer
                    || matches!(shared_access, Some((_, oxidite_proto::AttachMode::Viewer)))
                {
                    if !send_ws_control(
                        &server_tx,
                        ServerMsg::Error {
                            code: ErrorCode::Unauthorized,
                            message: "Viewer clients cannot resize the terminal".into(),
                        },
                    )
                    .await
                    {
                        break;
                    }
                    continue;
                }
                let clamped = oxidite_proto::TermSize {
                    cols: size.cols.clamp(1, 500),
                    rows: size.rows.clamp(1, 200),
                };
                if !link.send(ClientMsg::Resize(clamped)).await {
                    let node = link.node().to_string();
                    report_remote_loss(&server_tx, &node).await;
                    break;
                }
                continue;
            }
            if matches!(
                client_msg,
                ClientMsg::TakeoverWriter | ClientMsg::Input(_) | ClientMsg::Ack { .. }
            ) {
                if !link.send(client_msg).await {
                    let node = link.node().to_string();
                    report_remote_loss(&server_tx, &node).await;
                    break;
                }
                continue;
            }
            if matches!(client_msg, ClientMsg::Detach) {
                let _ = link.send(ClientMsg::Detach).await;
                if let Some(link) = remote.take() {
                    link.close().await;
                }
                break;
            }
            if matches!(client_msg, ClientMsg::Kill) {
                let sid = link.session();
                if !is_admin && !state.auth.is_session_owner(sid, &user_id) {
                    let _ = server_tx
                        .send(ServerMsg::Error {
                            code: ErrorCode::Unauthorized,
                            message: "You do not own this session".into(),
                        })
                        .await;
                    continue;
                }
                AuditLogger::record(AuditEvent::SessionTerminated {
                    session_id: &sid.to_string(),
                    user: &user_id,
                });
                state.auth.remove_session_owner(sid);
                let _ = link.send(ClientMsg::Kill).await;
                if let Some(link) = remote.take() {
                    link.close().await;
                }
                break;
            }
        }

        match client_msg {
            ClientMsg::Create { backend, size } => {
                if let Some(ref req_id) = create_request_id
                    && let Some(existing_sid) =
                        state.manager.lookup_create_request(&user_id, req_id)
                {
                    current_session = Some(existing_sid);
                    let _ = server_tx
                        .send(ServerMsg::Created {
                            session: existing_sid,
                        })
                        .await;
                    continue;
                }
                let size = oxidite_proto::TermSize {
                    cols: size.cols.clamp(1, 500),
                    rows: size.rows.clamp(1, 200),
                };
                if shared_access.is_some() {
                    let _ = server_tx
                        .send(ServerMsg::Error {
                            code: ErrorCode::Unauthorized,
                            message: "Share tokens cannot create sessions".into(),
                        })
                        .await;
                    continue;
                }

                let current_user_sessions = state.auth.user_sessions(&user_id);
                let mut active_user_sessions = 0usize;
                for sid in current_user_sessions {
                    if state.manager.get(sid).is_none()
                        && state.manager.get_exit_state(sid).is_some()
                    {
                        state.auth.remove_session_owner(sid);
                    } else {
                        active_user_sessions += 1;
                    }
                }
                active_user_sessions += state.auth.pending_creates_for(&user_id);
                if !is_cluster && active_user_sessions >= state.security.max_sessions_per_user {
                    let _ = send_ws_control(
                        &server_tx,
                        ServerMsg::Error {
                            code: ErrorCode::BackendError,
                            message: format!(
                                "Maximum session limit ({}) reached",
                                state.security.max_sessions_per_user
                            ),
                        },
                    )
                    .await;
                    continue;
                }

                match backend {
                    oxidite_proto::BackendSpec::LocalPty { shell, cwd } => {
                        if !state.security.is_local_pty_allowed() {
                            let _ = server_tx
                                .send(ServerMsg::Error {
                                    code: ErrorCode::Unauthorized,
                                    message: "Local PTY is disabled on non-loopback binds".into(),
                                })
                                .await;
                            continue;
                        }

                        if let Err(e) = oxidite_pty::resolve_safe_shell(shell.as_deref()) {
                            let code = match e {
                                oxidite_pty::ShellError::ArbitraryPathRejected(_) => {
                                    ErrorCode::InvalidMessage
                                }
                                oxidite_pty::ShellError::PowerShellUnavailable
                                | oxidite_pty::ShellError::ProfileUnavailable(_) => {
                                    ErrorCode::BackendError
                                }
                            };
                            let _ = server_tx
                                .send(ServerMsg::Error {
                                    code,
                                    message: e.to_string(),
                                })
                                .await;
                            continue;
                        }

                        let sec_for_cwd = state.security.clone();
                        let resolved_cwd = match cwd {
                            Some(raw) if !raw.trim().is_empty() => {
                                let raw_trimmed = raw.trim().to_string();
                                match tokio::task::spawn_blocking(move || {
                                    let canon = security::canonical_clean_path(
                                        std::path::Path::new(&raw_trimmed),
                                    )
                                    .ok_or_else(|| {
                                        std::io::Error::new(
                                            std::io::ErrorKind::NotFound,
                                            "working directory does not exist",
                                        )
                                    })?;
                                    if !canon.is_dir() {
                                        return Err(std::io::Error::new(
                                            std::io::ErrorKind::NotADirectory,
                                            "working directory is not a directory",
                                        ));
                                    }
                                    if !sec_for_cwd.is_workspace_path_allowed(&canon) {
                                        return Err(std::io::Error::new(
                                            std::io::ErrorKind::PermissionDenied,
                                            "working directory outside permitted workspace roots",
                                        ));
                                    }
                                    Ok(canon)
                                })
                                .await
                                {
                                    Ok(Ok(canon)) => Some(canon),
                                    Ok(Err(e))
                                        if e.kind() == std::io::ErrorKind::PermissionDenied =>
                                    {
                                        let _ = server_tx
                                            .send(ServerMsg::Error {
                                                code: ErrorCode::Unauthorized,
                                                message: "Working directory is outside allowed workspace roots".into(),
                                            })
                                            .await;
                                        continue;
                                    }
                                    Ok(Err(e)) => {
                                        let _ = server_tx
                                            .send(ServerMsg::Error {
                                                code: ErrorCode::InvalidMessage,
                                                message: format!("Invalid working directory: {e}"),
                                            })
                                            .await;
                                        continue;
                                    }
                                    Err(e) => {
                                        let _ = server_tx
                                            .send(ServerMsg::Error {
                                                code: ErrorCode::BackendError,
                                                message: e.to_string(),
                                            })
                                            .await;
                                        continue;
                                    }
                                }
                            }
                            _ => tokio::task::spawn_blocking(move || {
                                sec_for_cwd.resolve_default_cwd()
                            })
                            .await
                            .ok()
                            .flatten(),
                        };

                        let cwd_for_pty = resolved_cwd
                            .as_ref()
                            .map(|p| p.to_string_lossy().into_owned());

                        match state
                            .manager
                            .create(
                                oxidite_proto::BackendSpec::LocalPty {
                                    shell,
                                    cwd: cwd_for_pty.clone(),
                                },
                                size,
                            )
                            .await
                        {
                            Ok(sid) => {
                                if let Some(req_id) = create_request_id {
                                    state.manager.record_create_request(
                                        user_id.clone(),
                                        req_id,
                                        sid,
                                    );
                                }
                                if let Some(cwd_path) = resolved_cwd {
                                    state.manager.set_cwd(sid, cwd_path);
                                }
                                let _ = state
                                    .directory
                                    .claim(
                                        sid,
                                        state.node_id.clone(),
                                        lease_keeper::SESSION_LEASE_TTL,
                                    )
                                    .await;
                                state.auth.set_session_owner(sid, &user_id);
                                if let Some(pg_pool) = state.devices.pg_pool() {
                                    let cwd_s = cwd_for_pty.as_deref();
                                    let _ = cluster_adoption::register_session(
                                        pg_pool,
                                        &sid.to_string(),
                                        &state.node_id,
                                        &user_id,
                                        false,
                                        None,
                                        None,
                                        None,
                                        None,
                                        cwd_s,
                                    )
                                    .await;
                                }
                                AuditLogger::record(AuditEvent::SessionCreated {
                                    session_id: &sid.to_string(),
                                    backend_kind: "local_pty",
                                    user: &user_id,
                                });
                                current_session = Some(sid);
                                let _ = server_tx.send(ServerMsg::Created { session: sid }).await;
                            }
                            Err(e) => {
                                let _ = server_tx
                                    .send(ServerMsg::Error {
                                        code: ErrorCode::BackendError,
                                        message: e.to_string(),
                                    })
                                    .await;
                            }
                        }
                    }
                    oxidite_proto::BackendSpec::Telnet { host, port } => {
                        pending_ssh_adopt_meta = None;
                        if !pending_create_reserved {
                            state.auth.inc_pending_create(&user_id);
                            pending_create_reserved = true;
                        }
                        let sid = oxidite_proto::SessionId::new_v4();
                        pending_ssh_sid = Some(sid);
                        pending_ssh_req_id = create_request_id;
                        pending_ssh_meta = None;
                        ssh_hostkey_reply = None;
                        ssh_auth_reply = None;
                        let dtx = ssh_done_tx.clone();
                        tokio::spawn(async move {
                            let res =
                                oxidite_session::telnet::TelnetBackend::connect(&host, port, size)
                                    .await
                                    .map(boxed);
                            if let Err(tokio::sync::mpsc::error::SendError((
                                _,
                                _,
                                Ok(mut backend),
                            ))) = dtx.send((sid, size, res)).await
                            {
                                let _ = backend.kill().await;
                            }
                        });
                    }
                    oxidite_proto::BackendSpec::Ssh {
                        host,
                        port,
                        user,
                        mut auth,
                        multiplexer,
                    } => {
                        if let oxidite_proto::AuthSpec::PublicKey {
                            ref mut key_path, ..
                        } = auth
                        {
                            let sec_ssh = state.security.clone();
                            let kp = key_path.clone();
                            match tokio::task::spawn_blocking(move || {
                                sec_ssh.validate_ssh_key_path(&kp)
                            })
                            .await
                            {
                                Ok(Ok(canon_key)) => {
                                    *key_path = canon_key.to_string_lossy().into_owned();
                                }
                                Ok(Err(msg)) => {
                                    let _ = server_tx
                                        .send(ServerMsg::Error {
                                            code: ErrorCode::BackendError,
                                            message: msg.to_string(),
                                        })
                                        .await;
                                    continue;
                                }
                                Err(_) => {
                                    let _ = server_tx
                                        .send(ServerMsg::Error {
                                            code: ErrorCode::BackendError,
                                            message: "SSH key validation failed".into(),
                                        })
                                        .await;
                                    continue;
                                }
                            }
                        }

                        pending_ssh_adopt_meta = None;
                        if !pending_create_reserved {
                            state.auth.inc_pending_create(&user_id);
                            pending_create_reserved = true;
                        }
                        let sid = oxidite_proto::SessionId::new_v4();
                        pending_ssh_sid = Some(sid);
                        pending_ssh_req_id = create_request_id;
                        pending_ssh_meta = Some((
                            sid,
                            host.clone(),
                            port,
                            user.clone(),
                            matches!(multiplexer, oxidite_proto::Multiplexer::Tmux),
                        ));
                        ssh_hostkey_reply = None;
                        ssh_auth_reply = None;

                        let ssh_cfg = oxidite_ssh::SshConfig {
                            host,
                            port,
                            user,
                            auth,
                            multiplexer,
                            keepalive_interval_secs: 15,
                            keepalive_max_misses: 3,
                        };
                        let known_hosts = state.known_hosts.clone();
                        let ptx = ssh_prompt_tx.clone();
                        let dtx = ssh_done_tx.clone();
                        tokio::spawn(async move {
                            let res = oxidite_ssh::SshBackend::connect(
                                sid,
                                ssh_cfg,
                                size,
                                known_hosts,
                                ptx,
                            )
                            .await;
                            if let Err(tokio::sync::mpsc::error::SendError((
                                _,
                                _,
                                Ok(mut backend),
                            ))) = dtx.send((sid, size, res.map(boxed))).await
                            {
                                let _ = backend.kill().await;
                            }
                        });
                    }
                }
            }
            ClientMsg::HostKeyDecision { accept } => {
                if let Some(reply) = ssh_hostkey_reply.take() {
                    let _ = reply.send(accept);
                }
            }
            ClientMsg::AuthResponse { answers } => {
                if let Some(reply) = ssh_auth_reply.take() {
                    let _ = reply.send(answers);
                }
            }
            ClientMsg::Attach {
                session,
                last_offset,
                mode,
            } => {
                let actual_mode = if let Some((shared_sid, share_mode)) = shared_access {
                    if session != shared_sid {
                        let _ = server_tx
                            .send(ServerMsg::Error {
                                code: ErrorCode::Unauthorized,
                                message: "Share token not valid for this session".into(),
                            })
                            .await;
                        continue;
                    }
                    share_mode
                } else {
                    if !is_admin && !is_cluster && !state.auth.is_session_owner(session, &user_id) {
                        let _ = server_tx
                            .send(ServerMsg::Error {
                                code: ErrorCode::Unauthorized,
                                message: "You do not own this session".into(),
                            })
                            .await;
                        continue;
                    }
                    mode
                };

                // Multi-node ownership: the directory says which gateway hosts this session.
                if let Ok(Some(owner)) = state.directory.lookup(session).await
                    && owner.node != state.node_id
                {
                    if is_cluster {
                        // A peer already routed this here; never forward a second time (no loops).
                        let _ = server_tx
                            .send(ServerMsg::Error {
                                code: ErrorCode::SessionNotFound,
                                message: format!(
                                    "Session {session} is not hosted on node {}",
                                    state.node_id
                                ),
                            })
                            .await;
                        continue;
                    }
                    let Some(cluster) = state.cluster.clone() else {
                        let _ = server_tx
                            .send(ServerMsg::Error {
                                code: ErrorCode::SessionNotFound,
                                message: format!(
                                    "Session {session} is hosted on remote node {}",
                                    owner.node
                                ),
                            })
                            .await;
                        continue;
                    };

                    // Leave any local attachment or earlier bridge before routing elsewhere.
                    if let Some(tx) = current_tx.take() {
                        let _ = tx
                            .send(ActorCmd::Detach {
                                client_id: Some(client_id),
                            })
                            .await;
                    }
                    if let Some(prev) = session_forward_task.take() {
                        prev.abort();
                    }
                    remote = None;

                    next_link_id += 1;
                    match cluster
                        .attach_remote(
                            &owner.node,
                            session,
                            last_offset,
                            actual_mode,
                            next_link_id,
                            server_tx.clone(),
                            remote_lost_tx.clone(),
                        )
                        .await
                    {
                        Ok(link) => {
                            AuditLogger::record(AuditEvent::SessionAttached {
                                session_id: &session.to_string(),
                                mode: match actual_mode {
                                    oxidite_proto::AttachMode::Writer => "writer",
                                    oxidite_proto::AttachMode::Viewer => "viewer",
                                },
                                user: &user_id,
                            });
                            tracing::info!(%session, node = %owner.node, "routing attach to the owning node");
                            current_session = Some(session);
                            current_mode = actual_mode;
                            remote = Some(link);
                        }
                        Err(err) => {
                            tracing::warn!(%session, node = %owner.node, error = %err, "cross-node attach failed");
                            let _ = server_tx
                                .send(ServerMsg::Error {
                                    code: ErrorCode::BackendError,
                                    message: err.to_string(),
                                })
                                .await;
                        }
                    }
                    continue;
                }

                if let Some(handle) = state.manager.get(session) {
                    if let Some(prev_link) = remote.take() {
                        prev_link.close().await;
                    }
                    if current_session != Some(session)
                        && let Some(prev_tx) = current_tx.take()
                    {
                        let _ = prev_tx
                            .send(ActorCmd::Detach {
                                client_id: Some(client_id),
                            })
                            .await;
                    }
                    if let Some(prev_fwd) = session_forward_task.take() {
                        prev_fwd.abort();
                    }
                    current_session = Some(session);
                    current_mode = actual_mode;
                    current_tx = Some(handle.tx.clone());

                    if !attach_local_session(
                        session,
                        last_offset,
                        actual_mode,
                        client_id,
                        &user_id,
                        &handle.tx,
                        &server_tx,
                        &mut session_forward_task,
                    )
                    .await
                    {
                        break;
                    }
                } else if let Some(exit_state) = state.manager.get_exit_state(session) {
                    let message = match &exit_state {
                        SessionState::Exited { code: Some(c) } => {
                            format!("Session {session} exited with code {c}")
                        }
                        SessionState::Exited { code: None } => {
                            format!("Session {session} exited")
                        }
                        SessionState::Failed { reason } => reason.clone(),
                        _ => format!("Session {session} already ended"),
                    };
                    let _ = server_tx
                        .send(ServerMsg::State {
                            session,
                            state: exit_state.clone(),
                        })
                        .await;
                    if let SessionState::Exited { code } = exit_state {
                        let _ = server_tx.send(ServerMsg::Exit { code }).await;
                    }
                    let _ = server_tx
                        .send(ServerMsg::Error {
                            code: ErrorCode::SessionExited,
                            message,
                        })
                        .await;
                } else if !is_cluster
                    && let Some(pg_pool) = state.devices.pg_pool()
                    && let Ok(target) = cluster_adoption::try_claim_orphaned_session(
                        pg_pool,
                        &session.to_string(),
                        &state.node_id,
                        &user_id,
                        user_id == "admin"
                            || state.auth.role_for_user_id(&user_id) == auth::UserRole::Admin,
                    )
                    .await
                {
                    tracing::info!(
                        %session,
                        host = %target.ssh_host,
                        tmux = %target.tmux_session_name,
                        epoch = target.lease_epoch,
                        "lazily adopting orphaned SSH+tmux session on attach"
                    );
                    let adopt_cfg = oxidite_ssh::SshConfig {
                        host: target.ssh_host.clone(),
                        port: target.ssh_port,
                        user: target.ssh_user.clone(),
                        auth: oxidite_proto::AuthSpec::Interactive,
                        multiplexer: oxidite_proto::Multiplexer::Tmux,
                        keepalive_interval_secs: 15,
                        keepalive_max_misses: 3,
                    };
                    let adopt_size = oxidite_proto::TermSize::default();
                    let known_hosts = state.known_hosts.clone();
                    let ptx = ssh_prompt_tx.clone();
                    let dtx = ssh_done_tx.clone();
                    if pending_create_reserved {
                        state.auth.dec_pending_create(&user_id);
                        pending_create_reserved = false;
                    }
                    pending_ssh_sid = Some(session);
                    pending_ssh_adopt_meta =
                        Some((pg_pool.clone(), state.node_id.clone(), target.lease_epoch));
                    pending_ssh_meta = Some((
                        session,
                        target.ssh_host,
                        target.ssh_port,
                        target.ssh_user,
                        true,
                    ));
                    ssh_hostkey_reply = None;
                    ssh_auth_reply = None;
                    tokio::spawn(async move {
                        let res = oxidite_ssh::SshBackend::connect(
                            session,
                            adopt_cfg,
                            adopt_size,
                            known_hosts,
                            ptx,
                        )
                        .await;
                        if let Err(tokio::sync::mpsc::error::SendError((_, _, Ok(mut backend)))) =
                            dtx.send((session, adopt_size, res.map(boxed))).await
                        {
                            let _ = backend.kill().await;
                        }
                    });
                } else {
                    let _ = server_tx
                        .send(ServerMsg::Error {
                            code: ErrorCode::SessionNotFound,
                            message: format!("Session {session} not found"),
                        })
                        .await;
                }
            }
            ClientMsg::TakeoverWriter => {
                if matches!(shared_access, Some((_, oxidite_proto::AttachMode::Viewer))) {
                    let _ = server_tx
                        .send(ServerMsg::Error {
                            code: ErrorCode::Unauthorized,
                            message: "Read-only share links cannot take writer control".into(),
                        })
                        .await;
                    continue;
                }
                current_mode = oxidite_proto::AttachMode::Writer;
                if let Some(tx) = &current_tx {
                    let (resp_tx, resp_rx) = oneshot::channel();
                    let _ = tx
                        .send(ActorCmd::TakeoverWriter {
                            client_id,
                            resp: resp_tx,
                        })
                        .await;
                    let _ = resp_rx.await;
                }
            }
            ClientMsg::Input(bytes) => {
                if let Some(tx) = &current_tx {
                    let _ = tx
                        .send(ActorCmd::Input {
                            client_id: Some(client_id),
                            bytes,
                        })
                        .await;
                }
            }
            ClientMsg::Resize(size) => {
                if current_mode == oxidite_proto::AttachMode::Viewer
                    || matches!(shared_access, Some((_, oxidite_proto::AttachMode::Viewer)))
                {
                    let _ = server_tx
                        .send(ServerMsg::Error {
                            code: ErrorCode::Unauthorized,
                            message: "Viewer clients cannot resize the terminal".into(),
                        })
                        .await;
                    continue;
                }
                let size = oxidite_proto::TermSize {
                    cols: size.cols.clamp(1, 500),
                    rows: size.rows.clamp(1, 200),
                };
                if let Some(tx) = &current_tx {
                    let _ = tx.send(ActorCmd::Resize { size }).await;
                }
            }
            ClientMsg::Ack { offset } => {
                if let Some(tx) = &current_tx {
                    let _ = tx
                        .send(ActorCmd::Ack {
                            client_id: Some(client_id),
                            offset,
                        })
                        .await;
                }
            }
            ClientMsg::Ping { nonce } => {
                if !send_ws_control(&server_tx, ServerMsg::Pong { nonce }).await {
                    break;
                }
            }
            ClientMsg::Detach => {
                if let Some(tx) = &current_tx {
                    let _ = tx
                        .send(ActorCmd::Detach {
                            client_id: Some(client_id),
                        })
                        .await;
                }
                break;
            }
            ClientMsg::Kill => {
                if let Some(sid) = current_session {
                    if !is_admin && !is_cluster && !state.auth.is_session_owner(sid, &user_id) {
                        let _ = server_tx
                            .send(ServerMsg::Error {
                                code: ErrorCode::Unauthorized,
                                message: "You do not own this session".into(),
                            })
                            .await;
                        continue;
                    }
                    AuditLogger::record(AuditEvent::SessionTerminated {
                        session_id: &sid.to_string(),
                        user: &user_id,
                    });
                    cleanup_killed_session(&state, sid, current_tx.as_ref()).await;
                    current_tx = None;
                }
                if let Some(tx) = &current_tx {
                    let _ = tx.send(ActorCmd::Kill).await;
                }
                break;
            }
            _ => {}
        }
    }

    if pending_create_reserved {
        state.auth.dec_pending_create(&user_id);
    }
    if let Some(sid) = pending_ssh_sid.take()
        && let Some((pg, adopt_node, epoch)) = pending_ssh_adopt_meta.take()
    {
        let _ =
            cluster_adoption::mark_session_exited_fenced(&pg, &sid.to_string(), &adopt_node, epoch)
                .await;
    }
    state.device_connections.unregister(client_id);
    if let Some(link) = remote.take() {
        // Deliver anything the client sent just before disconnecting, then detach from the owner.
        link.close().await;
    }
    if let Some(h) = session_forward_task.take() {
        h.abort();
    }
    if let Some(tx) = current_tx {
        let _ = tx
            .send(ActorCmd::Detach {
                client_id: Some(client_id),
            })
            .await;
    }
    forward_task.abort();
}

async fn send_ws_control(server_tx: &mpsc::Sender<ServerMsg>, msg: ServerMsg) -> bool {
    tokio::time::timeout(Duration::from_secs(2), server_tx.send(msg))
        .await
        .is_ok_and(|r| r.is_ok())
}

#[allow(clippy::too_many_arguments)]
async fn attach_local_session(
    session: SessionId,
    last_offset: Option<u64>,
    actual_mode: AttachMode,
    client_id: u64,
    user_id: &str,
    actor_tx: &mpsc::Sender<ActorCmd>,
    server_tx: &mpsc::Sender<ServerMsg>,
    session_forward_task: &mut Option<tokio::task::JoinHandle<()>>,
) -> bool {
    let (resp_tx, resp_rx) = oneshot::channel();
    if actor_tx
        .send(ActorCmd::Attach {
            mode: actual_mode,
            last_offset,
            client_id: Some(client_id),
            resp: resp_tx,
        })
        .await
        .is_err()
    {
        return true;
    }
    let Ok(mut attach_res) = resp_rx.await else {
        return true;
    };
    AuditLogger::record(AuditEvent::SessionAttached {
        session_id: &session.to_string(),
        mode: match actual_mode {
            AttachMode::Writer => "writer",
            AttachMode::Viewer => "viewer",
        },
        user: user_id,
    });
    if !send_ws_control(
        server_tx,
        ServerMsg::Attached {
            session,
            mode: actual_mode,
            start: attach_res.start.clone(),
            client_id: Some(client_id.to_string()),
        },
    )
    .await
    {
        return false;
    }
    if let Some(snap) = attach_res.snapshot {
        if !send_ws_control(
            server_tx,
            ServerMsg::Snapshot {
                offset: attach_res.current_offset,
                bytes: snap,
            },
        )
        .await
        {
            return false;
        }
    } else {
        let mut next_offset = last_offset.unwrap_or(0);
        for chunk in attach_res.replay_chunks {
            let chunk_len = chunk.len() as u64;
            if !send_ws_control(
                server_tx,
                ServerMsg::Output {
                    offset: next_offset,
                    bytes: chunk,
                },
            )
            .await
            {
                return false;
            }
            next_offset = next_offset.saturating_add(chunk_len);
        }
    }
    if let Some(prev) = session_forward_task.take() {
        prev.abort();
    }
    let stx = server_tx.clone();
    let lag_sid = session;
    let lag_handle = actor_tx.clone();
    let lag_cid = client_id;
    *session_forward_task = Some(tokio::spawn(async move {
        loop {
            match attach_res.rx.recv().await {
                Ok(smsg) => {
                    if stx.send(smsg).await.is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(
                        session = %lag_sid,
                        skipped,
                        "client broadcast receiver lagged; sending resync snapshot"
                    );
                    let (r_tx, r_rx) = oneshot::channel();
                    if lag_handle
                        .send(ActorCmd::ResyncAttach {
                            client_id: lag_cid,
                            resp: r_tx,
                        })
                        .await
                        .is_ok()
                        && let Ok(resync) = r_rx.await
                        && let Some(snap) = resync.snapshot
                    {
                        attach_res.rx = resync.rx;
                        let attached_sent = send_ws_control(
                            &stx,
                            ServerMsg::Attached {
                                session: lag_sid,
                                mode: resync.mode,
                                start: oxidite_proto::ReplayStart::Snapshot {
                                    at: resync.current_offset,
                                },
                                client_id: Some(lag_cid.to_string()),
                            },
                        )
                        .await;
                        if !attached_sent
                            || !send_ws_control(
                                &stx,
                                ServerMsg::Snapshot {
                                    offset: resync.current_offset,
                                    bytes: snap,
                                },
                            )
                            .await
                        {
                            break;
                        }
                    } else {
                        let _ = stx
                            .send(ServerMsg::Error {
                                code: ErrorCode::BufferExceeded,
                                message: "Output stream lagged; reconnect to resync".into(),
                            })
                            .await;
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    }));
    true
}

fn boxed(backend: impl oxidite_session::Backend + 'static) -> Box<dyn oxidite_session::Backend> {
    Box::new(backend)
}
