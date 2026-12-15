//! Oxidite session server (oxidited) library.

#![allow(clippy::collapsible_if, clippy::useless_conversion)]

pub mod api_error;
pub mod auth;
pub mod authz;
pub mod cluster;
pub mod cluster_adoption;
pub mod complete_api;
pub mod device_connections;
pub mod devices;
pub mod embedded_web;
pub mod git_api;
pub mod git_network;
pub mod lease_keeper;
pub mod metrics;
pub mod origin_guard;
pub mod project_scan;
pub mod qr;
pub mod routing;
pub mod runner;
pub mod security;
pub mod settings;
pub mod share;
pub mod tls;

use axum::{
    Json, Router,
    extract::{
        Path, Request, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
};
use futures_util::{SinkExt, StreamExt};
use oxidite_proto::{
    AttachMode, ClientMsg, ErrorCode, PROTOCOL_VERSION, ServerMsg, SessionId, SessionState,
    pack_server_msg, unpack_client_msg,
};
use oxidite_session::{
    actor::{ActorCmd, AgentContext},
    manager::SessionManager,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

fn process_probe_cache() -> &'static Arc<oxidite_pty::agent_detect::ProcessProbeCache> {
    static PROBE: OnceLock<Arc<oxidite_pty::agent_detect::ProcessProbeCache>> = OnceLock::new();
    PROBE.get_or_init(|| Arc::new(oxidite_pty::agent_detect::ProcessProbeCache::default()))
}

pub(crate) fn graceful_shutdown_notify() -> &'static Arc<tokio::sync::Notify> {
    static SHUTDOWN: OnceLock<Arc<tokio::sync::Notify>> = OnceLock::new();
    SHUTDOWN.get_or_init(|| Arc::new(tokio::sync::Notify::new()))
}

const WS_HELLO_TIMEOUT: Duration = Duration::from_secs(10);
static PRE_AUTH_WS_HANDSHAKES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(64);

fn origin_policy_for(state: &AppState) -> origin_guard::OriginPolicy {
    origin_guard::OriginPolicy::from_csv(&state.security.allowed_origins.join(","))
}

fn is_ws_origin_allowed(
    state: &AppState,
    peer: Option<std::net::SocketAddr>,
    headers: &HeaderMap,
) -> bool {
    let origin_str = match headers.get(header::ORIGIN) {
        None => return true,
        Some(val) => match val.to_str() {
            Ok(s) => s,
            Err(_) => return false,
        },
    };
    let policy = origin_policy_for(state);
    if policy.is_origin_str_allowed(origin_str) {
        return true;
    }

    let is_loopback_peer = peer.is_some_and(|p| p.ip().is_loopback());
    let host = if is_loopback_peer {
        headers
            .get("x-forwarded-host")
            .or_else(|| headers.get(header::HOST))
    } else {
        headers.get(header::HOST)
    }
    .and_then(|h| h.to_str().ok())
    .and_then(|raw| raw.split(',').next())
    .map(str::trim);

    // Block arbitrary *.ts.net Origins unless explicitly listed in OXIDITE_ALLOWED_ORIGINS,
    // and never trust tauri.localhost over a reverse proxy (e.g. Tailscale Serve).
    let lower = origin_str.to_ascii_lowercase();
    if lower.contains(".ts.net")
        || (security::is_proxied_request(headers) && lower.contains("tauri.localhost"))
    {
        return false;
    }
    state
        .security
        .is_origin_allowed_for_host(Some(origin_str), host)
}
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::auth::UserStore;
use crate::security::{
    AuditEvent, AuditLogger, RateLimiter, SecurityConfig, security_headers_middleware,
};
use crate::share::ShareStore;

#[derive(Clone)]
pub struct AppState {
    pub manager: SessionManager,
    pub token: String,
    pub static_dir: String,
    pub known_hosts: oxidite_ssh::KnownHostsStore,
    pub security: SecurityConfig,
    pub auth: UserStore,
    pub shares: ShareStore,
    pub rate_limiter: RateLimiter,
    pub metrics: metrics::MetricsCollector,
    pub node_id: String,
    pub directory: std::sync::Arc<dyn oxidite_directory::SessionDirectory>,
    pub devices: devices::DeviceStore,
    pub device_connections: device_connections::DeviceConnectionRegistry,
    /// Cross-node routing. `None` keeps a gateway single-node: sessions owned by another node are
    /// reported as "hosted on remote node" instead of being proxied.
    pub cluster: Option<std::sync::Arc<cluster::ClusterConfig>>,
}

#[derive(Serialize)]
pub struct SessionInfo {
    pub id: String,
    pub state: SessionState,
    pub label: Option<String>,
    /// True when `label` is a name the user chose (`PATCH /sessions/:id`) rather than the default.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub custom_label: bool,
    pub workspace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub cwd_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_local: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adoptable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_status: Option<cluster_adoption::NodeHealth>,
}

fn short_cwd_hash(path: &std::path::Path) -> String {
    let normalized = path.to_string_lossy().replace('\\', "/");
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in normalized.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[derive(Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Serialize)]
pub struct LoginResponse {
    pub token: String,
    pub user_id: String,
    pub expires_in_secs: u64,
}

#[derive(Deserialize)]
pub struct CreateShareRequest {
    pub mode: Option<String>,
    pub ttl_secs: Option<u64>,
}

#[derive(Serialize)]
pub struct CreateShareResponse {
    pub token: String,
    pub mode: String,
    pub expires_in_secs: u64,
}

pub fn create_app(state: AppState) -> Router {
    let cors_sec = state.security.clone();
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(move |origin, request_parts| {
            let Some(origin_str) = origin.to_str().ok() else {
                return false;
            };
            let policy = origin_guard::OriginPolicy::from_csv(&cors_sec.allowed_origins.join(","));
            if policy.is_origin_str_allowed(origin_str) {
                return true;
            }
            let lower = origin_str.to_ascii_lowercase();
            if lower.contains(".ts.net")
                || (security::is_proxied_request(&request_parts.headers)
                    && lower.contains("tauri.localhost"))
            {
                return false;
            }
            let is_loopback_peer = request_parts
                .extensions
                .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
                .is_some_and(|c| c.0.ip().is_loopback());
            let host = if is_loopback_peer {
                request_parts
                    .headers
                    .get("x-forwarded-host")
                    .or_else(|| request_parts.headers.get(header::HOST))
            } else {
                request_parts.headers.get(header::HOST)
            }
            .and_then(|h| h.to_str().ok())
            .and_then(|raw| raw.split(',').next())
            .map(str::trim);
            cors_sec.is_origin_allowed_for_host(Some(origin_str), host)
        }))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            header::HeaderName::from_static("x-filename"),
        ]);

    let api_routes = || {
        Router::new()
            .route("/version", get(api_version_handler))
            .route("/login", post(login_handler))
            .route("/admin/shutdown", post(admin_shutdown_handler))
            .route("/sessions", get(list_sessions))
            .route("/sessions/:id/suspend", post(suspend_session_handler))
            .route(
                "/sessions/:id",
                delete(kill_session_handler).patch(rename_session_handler),
            )
            .route("/nodes", get(list_nodes_handler))
            .route("/overview", get(overview_handler))
            .route("/sessions/:id/share", post(create_share_handler))
            .route(
                "/sessions/:id/attachments",
                post(upload_session_attachment_handler)
                    .layer(axum::extract::DefaultBodyLimit::max(MAX_ATTACHMENT_BYTES)),
            )
            .route("/shares/:token", delete(revoke_share_handler))
            .route("/devices/enroll", post(enroll_device_handler))
            .route("/devices/grant", post(issue_device_grant_handler))
            .route(
                "/devices/grant/:id",
                get(get_device_grant_status_handler).delete(revoke_device_grant_handler),
            )
            .route("/devices", get(list_devices_handler))
            .route(
                "/devices/:id",
                patch(rename_device_handler).delete(revoke_device_handler),
            )
            .route("/runtime/shells", get(runtime_shells_handler))
            .route("/runtime/device-hint", get(runtime_device_hint_handler))
            .route("/runtime/open-console", post(runtime_open_console_handler))
            .route(
                "/settings",
                get(settings::get_settings_handler).put(settings::put_settings_handler),
            )
            .route("/fs/list", get(fs_list_handler))
            .route("/fs/read", get(fs_read_handler))
            .route("/project/scan", get(api_project_scan))
            .route("/git/changes", get(git_api::git_changes_handler))
            .route("/git/diff", get(git_api::git_diff_handler))
            .route("/git/log", get(git_api::git_log_handler))
            .route("/git/stage", post(git_api::git_stage_handler))
            .route("/git/commit", post(git_api::git_commit_handler))
            .route("/git/branches", get(git_api::git_branches_handler))
            .route("/git/checkout", post(git_api::git_checkout_handler))
            .route("/git/fetch", post(git_api::git_fetch_handler))
            .route("/git/worktree", post(git_api::git_worktree_handler))
            .route("/git/pull", post(git_api::git_pull_handler))
            .route("/git/push", post(git_api::git_push_handler))
            .route("/complete", get(complete_api::complete_handler))
    };

    Router::new()
        .route("/health", get(health_check))
        .route("/ready", get(metrics::readiness_handler))
        .route("/metrics", get(metrics::prometheus_metrics_handler))
        .nest("/api/v1", api_routes())
        .nest("/api", api_routes())
        .route("/ws", get(ws_handler))
        .fallback(embedded_web::serve_embedded_web)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            route_metrics_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_headers_middleware,
        ))
        .layer(cors)
        .layer(axum::extract::DefaultBodyLimit::max(256 * 1024))
        .with_state(state)
}

async fn route_metrics_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let start = std::time::Instant::now();
    let path = request.uri().path().to_string();
    let route_class = routing::classify_request_path(&path);
    let mut response = next.run(request).await;
    let duration = start.elapsed();
    let status = response.status();
    let bytes = response
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    state
        .metrics
        .observe_http(route_class, status, duration, bytes);

    if !response.headers().contains_key(header::CACHE_CONTROL) {
        if let Ok(val) = header::HeaderValue::from_str(routing::cache_control(route_class)) {
            response.headers_mut().insert(header::CACHE_CONTROL, val);
        }
    }
    if route_class == routing::RouteClass::Api {
        response.headers_mut().insert(
            header::HeaderName::from_static(api_error::API_VERSION_HEADER),
            header::HeaderValue::from_static(api_error::API_CURRENT_VERSION),
        );
    }

    response
}

async fn health_check() -> &'static str {
    "OK"
}

#[derive(Serialize)]
struct ApiVersionResponse {
    api_version: &'static str,
    server_version: &'static str,
    protocol_version: u16,
    base_paths: [&'static str; 2],
}

async fn api_version_handler() -> Json<ApiVersionResponse> {
    Json(ApiVersionResponse {
        api_version: "v1",
        server_version: env!("CARGO_PKG_VERSION"),
        protocol_version: PROTOCOL_VERSION,
        base_paths: ["/api/v1", "/api"],
    })
}

async fn admin_shutdown_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
) -> Result<StatusCode, api_error::ApiError> {
    if !peer.is_some_and(|p| p.0.ip().is_loopback()) || security::is_proxied_request(&headers) {
        return Err(api_error::ApiError::forbidden(
            "Daemon shutdown is restricted to direct local loopback callers",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    authz::authorize(&principal, authz::Action::AdminShutdown)?;
    graceful_shutdown_notify().notify_waiters();
    Ok(StatusCode::ACCEPTED)
}

async fn login_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    Json(payload): Json<LoginRequest>,
) -> Result<Json<LoginResponse>, api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "login");

    if !state.rate_limiter.check_limit(
        &rl_key,
        state.security.rate_limit_per_minute,
        Duration::from_secs(60),
    ) {
        AuditLogger::record(AuditEvent::SecurityViolation {
            reason: "Rate limit exceeded on login",
            remote_ip: &rl_key,
        });
        return Err(api_error::ApiError::rate_limited(
            "Too many login attempts; please wait before retrying",
        ));
    }

    let ttl = Duration::from_secs(3600);
    if let Some(token) = state
        .auth
        .login_async(payload.username.clone(), payload.password.clone(), ttl)
        .await
    {
        AuditLogger::record(AuditEvent::LoginAttempt {
            username: &payload.username,
            success: true,
            remote_ip: &rl_key,
        });
        Ok(Json(LoginResponse {
            token: token.token,
            user_id: token.user_id,
            expires_in_secs: ttl.as_secs(),
        }))
    } else {
        AuditLogger::record(AuditEvent::LoginAttempt {
            username: &payload.username,
            success: false,
            remote_ip: &rl_key,
        });
        Err(api_error::ApiError::unauthorized(
            "Invalid username or password",
        ))
    }
}

async fn create_share_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<CreateShareRequest>,
) -> Result<Json<CreateShareResponse>, api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "share");
    if !state
        .rate_limiter
        .check_limit(&rl_key, 30, Duration::from_secs(60))
    {
        return Err(api_error::ApiError::rate_limited(
            "Too many share creation requests",
        ));
    }
    let sid = uuid::Uuid::parse_str(&session_id)
        .map_err(|_| api_error::ApiError::bad_request("Invalid session UUID"))?;
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    let owner_matches = state.auth.is_session_owner(sid, &principal.user_id);
    authz::authorize(&principal, authz::Action::CreateShare { owner_matches })?;

    let mode = match payload.mode.as_deref() {
        Some("writer") | Some("Writer") => AttachMode::Writer,
        _ => AttachMode::Viewer,
    };
    let ttl_secs = payload
        .ttl_secs
        .unwrap_or(3600)
        .clamp(share::MIN_SHARE_TTL_SECS, share::MAX_SHARE_TTL_SECS);
    let share = state.shares.create_share_for_owner(
        sid,
        &principal.user_id,
        mode,
        Duration::from_secs(ttl_secs),
    );

    Ok(Json(CreateShareResponse {
        token: share.token,
        mode: match mode {
            AttachMode::Writer => "writer".into(),
            AttachMode::Viewer => "viewer".into(),
        },
        expires_in_secs: ttl_secs,
    }))
}

async fn revoke_share_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    Path(token): Path<String>,
) -> Result<StatusCode, api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "share");
    if !state
        .rate_limiter
        .check_limit(&rl_key, 30, Duration::from_secs(60))
    {
        return Err(api_error::ApiError::rate_limited(
            "Too many share revocation requests",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    let owner_key = if principal.is_admin() {
        "admin"
    } else {
        principal.user_id.as_str()
    };
    if state.shares.revoke_share_for_user(&token, owner_key) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(api_error::ApiError::not_found(
            "Share token not found or not owned by caller",
        ))
    }
}

#[derive(Deserialize)]
pub struct EnrollDeviceRequest {
    pub grant: String,
    pub label: Option<String>,
    #[serde(default)]
    pub replace_device_id: Option<String>,
}

#[derive(Serialize)]
pub struct EnrollDeviceResponse {
    pub device_id: String,
    pub user_id: String,
    pub token: String,
    pub label: String,
}

#[derive(Deserialize)]
pub struct DeviceGrantRequest {
    pub ttl_secs: Option<u64>,
}

#[derive(Serialize)]
pub struct DeviceGrantResponse {
    pub grant_id: String,
    pub grant: String,
    pub expires_in_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub share_url: Option<String>,
}

async fn enroll_device_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    Json(payload): Json<EnrollDeviceRequest>,
) -> Result<Json<EnrollDeviceResponse>, StatusCode> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "enroll");
    if !state
        .rate_limiter
        .check_limit(&rl_key, 20, Duration::from_secs(60))
    {
        AuditLogger::record(AuditEvent::SecurityViolation {
            reason: "Rate limit exceeded on device enrollment",
            remote_ip: &rl_key,
        });
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    let label = payload
        .label
        .unwrap_or_else(|| "Browser Device".to_string());
    let replace_id = payload
        .replace_device_id
        .as_deref()
        .and_then(|raw| uuid::Uuid::parse_str(raw.trim()).ok());
    match state
        .devices
        .enroll_with_replace(&payload.grant, &label, replace_id)
        .await
    {
        Ok(res) => {
            // Only close the superseded WebSocket if the DB verified the SAME user owned it.
            if let Some(old_id) = res.replaced_device_id {
                state.device_connections.close_local(old_id);
            }
            let dev_id_str = res.device_id.to_string();
            AuditLogger::record(AuditEvent::DeviceEnrolled {
                device_id: &dev_id_str,
                user: &res.user_id,
            });
            Ok(Json(EnrollDeviceResponse {
                device_id: res.device_id.to_string(),
                user_id: res.user_id,
                token: res.token,
                label: res.label,
            }))
        }
        Err(_) => Err(StatusCode::UNAUTHORIZED),
    }
}

async fn issue_device_grant_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    Json(payload): Json<DeviceGrantRequest>,
) -> Result<Json<DeviceGrantResponse>, api_error::ApiError> {
    let peer_opt = peer.map(|c| c.0);
    let rl_key = security::rate_limit_key_for_peer(peer_opt, &headers, "grant");
    if !state
        .rate_limiter
        .check_limit(&rl_key, 30, Duration::from_secs(60))
    {
        return Err(api_error::ApiError::rate_limited(
            "Too many pairing grant requests; retry shortly",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    authz::authorize(&principal, authz::Action::IssueDeviceGrant)?;

    // Default to 10-minute single-use pairing QR TTL (bounded 10s..=3600s).
    let ttl_secs = payload.ttl_secs.unwrap_or(600).clamp(10, 3600);
    match state
        .devices
        .issue_tracked_enrollment_grant(&principal.user_id, Duration::from_secs(ttl_secs))
        .await
    {
        Ok(issued) => {
            let peer_addr = peer_opt.unwrap_or_else(|| {
                std::net::SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, 0))
            });
            let fallback = state
                .security
                .bind_addr
                .map(|a| a.to_string())
                .unwrap_or_else(|| "127.0.0.1:3030".to_string());
            let policy = origin_policy_for(&state);
            // When the laptop calls from direct localhost (no X-Forwarded-Host), prefer the verified
            // private Tailscale HTTPS origin so phone cameras scanning the QR reach the laptop cleanly.
            let base = if peer_addr.ip().is_loopback() && !headers.contains_key("x-forwarded-host")
            {
                policy
                    .preferred_tailscale_origin()
                    .map(String::from)
                    .unwrap_or_else(|| policy.external_base_url(peer_addr, &headers, &fallback))
            } else {
                policy.external_base_url(peer_addr, &headers, &fallback)
            };
            Ok(Json(DeviceGrantResponse {
                grant_id: issued.grant_id.to_string(),
                share_url: Some(format!("{base}/#pair={}", issued.grant)),
                grant: issued.grant,
                expires_in_secs: ttl_secs,
            }))
        }
        Err(_) => Err(api_error::ApiError::internal(
            "Failed to issue device enrollment grant",
        )),
    }
}

async fn get_device_grant_status_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Path(grant_id_str): Path<String>,
    headers: HeaderMap,
) -> Result<Json<devices::GrantStatusInfo>, api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "grant_status");
    if !state
        .rate_limiter
        .check_limit(&rl_key, 120, Duration::from_secs(60))
    {
        return Err(api_error::ApiError::rate_limited(
            "Rate limit exceeded polling grant status",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    let grant_id = uuid::Uuid::parse_str(&grant_id_str)
        .map_err(|_| api_error::ApiError::bad_request("Invalid grant_id UUID"))?;
    match state
        .devices
        .grant_status(grant_id, &principal.user_id, principal.is_admin())
        .await
    {
        Ok(info) => Ok(Json(info)),
        Err(devices::DeviceAuthError::NotFound) => {
            Err(api_error::ApiError::not_found("Pairing grant not found"))
        }
        Err(devices::DeviceAuthError::Unauthorized) => Err(api_error::ApiError::forbidden(
            "You do not own this pairing grant",
        )),
        Err(_) => Err(api_error::ApiError::internal(
            "Failed to inspect pairing grant status",
        )),
    }
}

async fn revoke_device_grant_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Path(grant_id_str): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "grant_revoke");
    if !state
        .rate_limiter
        .check_limit(&rl_key, 60, Duration::from_secs(60))
    {
        return Err(api_error::ApiError::rate_limited(
            "Too many grant revocation requests",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    let grant_id = uuid::Uuid::parse_str(&grant_id_str)
        .map_err(|_| api_error::ApiError::bad_request("Invalid grant_id UUID"))?;
    match state
        .devices
        .revoke_grant(grant_id, &principal.user_id, principal.is_admin())
        .await
    {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(devices::DeviceAuthError::NotFound) => {
            Err(api_error::ApiError::not_found("Pairing grant not found"))
        }
        Err(devices::DeviceAuthError::Unauthorized) => Err(api_error::ApiError::forbidden(
            "You do not own this pairing grant",
        )),
        Err(_) => Err(api_error::ApiError::internal(
            "Failed to revoke pairing grant",
        )),
    }
}

#[derive(Deserialize, Default)]
pub struct ListDevicesQuery {
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub revoked: Option<bool>,
    pub q: Option<String>,
    pub envelope: Option<bool>,
}

async fn list_devices_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<ListDevicesQuery>,
) -> Result<Response, api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "devices_list");
    if !state.rate_limiter.check_limit(
        &rl_key,
        state.security.rate_limit_per_minute,
        Duration::from_secs(60),
    ) {
        return Err(api_error::ApiError::rate_limited(
            "Rate limit exceeded on devices endpoint",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    authz::authorize(&principal, authz::Action::ListDevices)?;

    let include_revoked = query.revoked == Some(true);
    let mut devices = state
        .devices
        .list_for_user_with_revoked(&principal.user_id, include_revoked)
        .await
        .map_err(|_| api_error::ApiError::internal("Failed to query paired devices"))?;

    if let Some(rev) = query.revoked {
        devices.retain(|d| d.revoked == rev);
    }
    if let Some(ref q) = query.q {
        let needle = q.trim().to_ascii_lowercase();
        if !needle.is_empty() {
            devices.retain(|d| {
                d.label.to_ascii_lowercase().contains(&needle)
                    || d.device_id
                        .to_string()
                        .to_ascii_lowercase()
                        .contains(&needle)
                    || d.user_id.to_ascii_lowercase().contains(&needle)
            });
        }
    }

    let devices: Vec<DeviceView> = devices
        .into_iter()
        .map(|info| DeviceView {
            connected: !info.revoked && state.device_connections.is_connected(info.device_id),
            info,
        })
        .collect();

    Ok(api_error::paginated_json_response(
        devices,
        query.limit,
        query.offset,
        query.envelope.unwrap_or(false),
    ))
}

/// A paired device plus whether it currently holds a live WebSocket to *this* gateway.
#[derive(Serialize)]
pub struct DeviceView {
    #[serde(flatten)]
    pub info: devices::DeviceInfo,
    pub connected: bool,
}

#[derive(Serialize)]
pub struct SessionCounts {
    pub total: usize,
    pub running: usize,
    pub detached: usize,
}

#[derive(Serialize)]
pub struct DeviceCounts {
    /// Active (non-revoked) paired devices.
    pub total: usize,
    /// Active devices with a live WebSocket to this gateway.
    pub connected: usize,
    pub revoked: usize,
}

#[derive(Serialize)]
pub struct NodeCounts {
    pub total: usize,
    pub healthy: usize,
}

/// Exact counts behind the console Overview, computed server-side so they never depend on a page size.
#[derive(Serialize)]
pub struct OverviewResponse {
    pub node_id: String,
    pub version: &'static str,
    pub sessions: SessionCounts,
    pub devices: DeviceCounts,
    pub nodes: NodeCounts,
}

async fn overview_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
) -> Result<Json<OverviewResponse>, api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "overview");
    if !state.rate_limiter.check_limit(
        &rl_key,
        state.security.rate_limit_per_minute,
        Duration::from_secs(60),
    ) {
        return Err(api_error::ApiError::rate_limited(
            "Rate limit exceeded on overview endpoint",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    authz::authorize(&principal, authz::Action::ViewOverview)?;

    let sessions = collect_sessions(&state, &principal).await;
    let running = sessions
        .iter()
        .filter(|s| matches!(s.state, SessionState::Running))
        .count();
    let detached = sessions
        .iter()
        .filter(|s| matches!(s.state, SessionState::Detached))
        .count();

    let all_devices = state
        .devices
        .list_for_user_with_revoked(&principal.user_id, true)
        .await
        .map_err(|_| api_error::ApiError::internal("Failed to query paired devices"))?;
    let revoked = all_devices.iter().filter(|d| d.revoked).count();
    let connected = all_devices
        .iter()
        .filter(|d| !d.revoked && state.device_connections.is_connected(d.device_id))
        .count();

    let nodes = collect_nodes(&state).await;

    Ok(Json(OverviewResponse {
        node_id: state.node_id.clone(),
        version: env!("CARGO_PKG_VERSION"),
        sessions: SessionCounts {
            total: sessions.len(),
            running,
            detached,
        },
        devices: DeviceCounts {
            total: all_devices.len() - revoked,
            connected,
            revoked,
        },
        nodes: NodeCounts {
            total: nodes.len(),
            healthy: nodes.iter().filter(|n| n.healthy).count(),
        },
    }))
}

#[derive(Deserialize)]
pub struct RenameDeviceRequest {
    pub label: String,
}

#[derive(Serialize)]
pub struct RenameDeviceResponse {
    pub device_id: String,
    pub label: String,
}

async fn rename_device_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Path(device_id_str): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<RenameDeviceRequest>,
) -> Result<Json<RenameDeviceResponse>, StatusCode> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "device_rename");
    if !state
        .rate_limiter
        .check_limit(&rl_key, 30, Duration::from_secs(60))
    {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    let user_id = authorize_session_rest(&state, &headers).await?;
    let device_id = uuid::Uuid::parse_str(&device_id_str).map_err(|_| StatusCode::BAD_REQUEST)?;
    if payload.label.trim().is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    match state
        .devices
        .rename(&user_id, device_id, &payload.label)
        .await
    {
        Ok(label) => Ok(Json(RenameDeviceResponse {
            device_id: device_id.to_string(),
            label,
        })),
        Err(devices::DeviceAuthError::NotFound) => Err(StatusCode::NOT_FOUND),
        Err(devices::DeviceAuthError::Unauthorized) => Err(StatusCode::UNAUTHORIZED),
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

#[derive(Serialize)]
struct RuntimeDeviceHintResponse {
    hostname: Option<String>,
}

/// Returns the local OS hostname ONLY to direct loopback callers (never to proxied Tailscale/LAN
/// clients) so a laptop opening its own localhost UI auto-detects its machine name cleanly without
/// leaking the host name over the network.
async fn runtime_device_hint_handler(
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
) -> Json<RuntimeDeviceHintResponse> {
    let is_direct_loopback = peer.is_some_and(|p| p.0.ip().is_loopback());
    if !is_direct_loopback || security::is_proxied_request(&headers) {
        return Json(RuntimeDeviceHintResponse { hostname: None });
    }
    let hostname = local_machine_hostname();
    Json(RuntimeDeviceHintResponse { hostname })
}

fn local_machine_hostname() -> Option<String> {
    if let Ok(name) = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")) {
        let clean = devices::sanitize_device_label(&name);
        if !clean.is_empty() && clean != "Default Device" {
            return Some(clean);
        }
    }
    #[cfg(unix)]
    if let Ok(raw) = std::fs::read_to_string("/etc/hostname") {
        let clean = devices::sanitize_device_label(&raw);
        if !clean.is_empty() && clean != "Default Device" {
            return Some(clean);
        }
    }
    None
}

#[derive(Serialize)]
struct OpenConsoleResponse {
    launched: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

fn find_oxidite_console_binary() -> Option<std::path::PathBuf> {
    let exe_name = if cfg!(windows) {
        "oxidite-console.exe"
    } else {
        "oxidite-console"
    };
    if let Ok(cur_exe) = std::env::current_exe()
        && let Some(dir) = cur_exe.parent()
    {
        let sibling = dir.join(exe_name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    #[cfg(windows)]
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let installed = std::path::PathBuf::from(local_app)
            .join("Oxidite")
            .join("bin")
            .join(exe_name);
        if installed.is_file() {
            return Some(installed);
        }
    }
    None
}

/// Launches or focuses the native desktop `oxidite-console` binary ONLY for authenticated
/// direct loopback callers (never over Tailscale or LAN proxies).
async fn runtime_open_console_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
) -> Result<Json<OpenConsoleResponse>, api_error::ApiError> {
    let peer_addr = peer.map(|c| c.0);
    let is_direct_loopback = peer_addr.is_some_and(|p| p.ip().is_loopback());
    if !is_direct_loopback || security::is_proxied_request(&headers) {
        return Err(api_error::ApiError::forbidden(
            "Desktop console launch is restricted to direct local loopback sessions",
        ));
    }

    let rl_key = security::rate_limit_key_for_peer(peer_addr, &headers, "open_console");
    if !state
        .rate_limiter
        .check_limit(&rl_key, 15, Duration::from_secs(60))
    {
        return Err(api_error::ApiError::rate_limited(
            "Too many console launch requests",
        ));
    }
    let _principal = authz::authenticate_bearer(&state, &headers).await?;

    let Some(bin) = find_oxidite_console_binary() else {
        return Ok(Json(OpenConsoleResponse {
            launched: false,
            reason: Some("oxidite-console executable not found beside oxidited".into()),
        }));
    };

    let spawn_res = tokio::task::spawn_blocking(move || {
        let mut cmd = std::process::Command::new(&bin);
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .env_remove("OXIDITE_TOKEN")
            .env_remove("OXIDITE_DEVICE_TOKEN")
            .env_remove("OXIDITE_CLUSTER_TOKEN");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            cmd.creation_flags(DETACHED_PROCESS);
        }
        cmd.spawn().map(|_| ())
    })
    .await
    .map_err(|_| api_error::ApiError::internal("Failed to spawn desktop console task"))?;

    match spawn_res {
        Ok(()) => Ok(Json(OpenConsoleResponse {
            launched: true,
            reason: None,
        })),
        Err(e) => Ok(Json(OpenConsoleResponse {
            launched: false,
            reason: Some(format!("Could not launch desktop console: {e}")),
        })),
    }
}

async fn revoke_device_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Path(device_id_str): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "device_revoke");
    if !state
        .rate_limiter
        .check_limit(&rl_key, 30, Duration::from_secs(60))
    {
        return Err(api_error::ApiError::rate_limited(
            "Too many device revocation requests",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    let device_id = uuid::Uuid::parse_str(&device_id_str)
        .map_err(|_| api_error::ApiError::bad_request("Invalid device UUID"))?;

    match state.devices.revoke(&principal.user_id, device_id).await {
        Ok(()) => {
            state.device_connections.close_local(device_id);
            Ok(StatusCode::NO_CONTENT)
        }
        Err(devices::DeviceAuthError::NotFound) => {
            Err(api_error::ApiError::not_found("Device not found"))
        }
        Err(devices::DeviceAuthError::Unauthorized) => Err(api_error::ApiError::unauthorized(
            "You do not own this device",
        )),
        Err(_) => Err(api_error::ApiError::internal("Failed to revoke device")),
    }
}

#[derive(Deserialize)]
pub struct FsListQuery {
    pub session: Option<String>,
    pub path: Option<String>,
}

#[derive(Serialize)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

#[derive(Serialize)]
pub struct FsListResponse {
    pub root: String,
    pub entries: Vec<FsEntry>,
}

#[derive(Serialize)]
pub struct FsReadResponse {
    pub path: String,
    pub name: String,
    pub content: String,
    pub truncated: bool,
}

async fn fs_list_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<FsListQuery>,
) -> Result<Json<FsListResponse>, StatusCode> {
    let user_id = git_api::check_auth(&state, peer.map(|c| c.0), &headers).await?;
    let raw_opt = q.path.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let Some(raw) = raw_opt
        && security::has_ntfs_ads(raw)
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let cwd = match git_api::resolve_session_cwd(&state, &user_id, q.session.as_deref()).await? {
        Some(dir) => dir,
        None => {
            let sec = state.security.clone();
            tokio::task::spawn_blocking(move || sec.resolve_default_cwd())
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
                .ok_or(StatusCode::BAD_REQUEST)?
        }
    };

    let target = match raw_opt {
        Some(raw) => {
            let raw_owned = raw.to_string();
            let sec = state.security.clone();
            tokio::task::spawn_blocking(move || {
                let p = std::path::PathBuf::from(raw_owned);
                let candidate = if p.is_absolute() { p } else { cwd.join(p) };
                let canon =
                    security::canonical_clean_path(&candidate).ok_or(StatusCode::NOT_FOUND)?;
                if !sec.is_workspace_path_allowed(&canon) {
                    return Err(StatusCode::FORBIDDEN);
                }
                Ok(canon)
            })
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)??
        }
        None => cwd,
    };

    let root_str = target.to_string_lossy().into_owned();
    let entries = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(&target) else {
            return out;
        };
        for entry in rd.flatten().take(300) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let path = entry.path().to_string_lossy().into_owned();
            out.push(FsEntry { name, path, is_dir });
        }
        out.sort_by(|a, b| {
            b.is_dir.cmp(&a.is_dir).then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
        });
        out
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(FsListResponse {
        root: root_str,
        entries,
    }))
}

async fn fs_read_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<FsListQuery>,
) -> Result<Json<FsReadResponse>, StatusCode> {
    const MAX_PREVIEW_BYTES: usize = 256 * 1024;
    let user_id = git_api::check_auth(&state, peer.map(|c| c.0), &headers).await?;
    let raw = q
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(StatusCode::BAD_REQUEST)?;
    if security::has_ntfs_ads(raw) {
        return Err(StatusCode::FORBIDDEN);
    }
    let cwd = match git_api::resolve_session_cwd(&state, &user_id, q.session.as_deref()).await? {
        Some(dir) => dir,
        None => {
            let sec = state.security.clone();
            tokio::task::spawn_blocking(move || sec.resolve_default_cwd())
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
                .ok_or(StatusCode::BAD_REQUEST)?
        }
    };
    let raw_owned = raw.to_string();
    let sec = state.security.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<FsReadResponse, StatusCode> {
        use std::io::Read;
        let p = std::path::PathBuf::from(raw_owned);
        let candidate = if p.is_absolute() { p } else { cwd.join(p) };
        let canon = security::canonical_clean_path(&candidate).ok_or(StatusCode::NOT_FOUND)?;
        if !sec.is_workspace_path_allowed(&canon) {
            return Err(StatusCode::FORBIDDEN);
        }
        if !canon.is_file() {
            return Err(StatusCode::BAD_REQUEST);
        }
        let file = std::fs::File::open(&canon).map_err(|_| StatusCode::FORBIDDEN)?;
        let mut buf = Vec::new();
        file.take((MAX_PREVIEW_BYTES + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let truncated = buf.len() > MAX_PREVIEW_BYTES;
        if truncated {
            buf.truncate(MAX_PREVIEW_BYTES);
        }
        if buf.contains(&0) {
            return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        let content = String::from_utf8_lossy(&buf).into_owned();
        let path_str = canon.to_string_lossy().into_owned();
        let name = canon
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&path_str)
            .to_string();
        Ok(FsReadResponse {
            path: path_str,
            name,
            content,
            truncated,
        })
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)??;

    Ok(Json(res))
}

#[derive(Deserialize)]
struct ProjectScanQuery {
    #[serde(alias = "session")]
    sid: Option<String>,
}

async fn api_project_scan(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<ProjectScanQuery>,
) -> Result<Json<project_scan::ProjectReport>, StatusCode> {
    let user_id = git_api::check_auth(&state, peer.map(|c| c.0), &headers).await?;
    let Some(cwd) = git_api::resolve_session_cwd(&state, &user_id, q.sid.as_deref()).await? else {
        return Err(StatusCode::BAD_REQUEST);
    };
    let report = project_scan::scan_project_dir(cwd)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(report))
}

async fn runtime_shells_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
) -> Result<Json<Vec<oxidite_proto::ShellCapability>>, api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "runtime_shells");
    if !state.rate_limiter.check_limit(
        &rl_key,
        state.security.rate_limit_per_minute,
        Duration::from_secs(60),
    ) {
        return Err(api_error::ApiError::rate_limited(
            "Rate limit exceeded on runtime shells endpoint",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    authz::authorize(&principal, authz::Action::AccessWorkspace)?;

    let allow_local = state.security.is_local_pty_allowed();
    let pwsh_available = if allow_local {
        tokio::task::spawn_blocking(oxidite_pty::is_powershell_available)
            .await
            .unwrap_or(false)
    } else {
        false
    };
    let capabilities = vec![
        oxidite_proto::ShellCapability {
            id: "default".to_string(),
            available: allow_local,
        },
        oxidite_proto::ShellCapability {
            id: "SystemPowerShell".to_string(),
            available: pwsh_available,
        },
    ];

    Ok(Json(capabilities))
}

#[derive(Deserialize, Default)]
pub struct ListSessionsQuery {
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub state: Option<String>,
    pub node_id: Option<String>,
    pub q: Option<String>,
    pub envelope: Option<bool>,
}

/// Every session the principal may see: local actors plus (with Postgres) cluster-wide rows.
async fn collect_sessions(state: &AppState, principal: &authz::AuthPrincipal) -> Vec<SessionInfo> {
    let user_id = principal.user_id.clone();
    let is_admin = principal.is_admin();

    state.auth.prune_expired_tokens();
    let home_dir = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()
        .filter(|s| !s.trim().is_empty());

    let all_ids = state.manager.list();
    let mut list = Vec::new();
    for id in all_ids {
        if !is_admin && !state.auth.is_session_owner(id, &user_id) {
            continue;
        }

        if let Some(handle) = state.manager.get(id) {
            let (tx, rx) = oneshot::channel();
            if handle
                .tx
                .send(ActorCmd::GetState { resp: tx })
                .await
                .is_ok()
                && let Ok(sess_state) = rx.await
            {
                let (actx_tx, actx_rx) = oneshot::channel();
                let AgentContext {
                    shell_pid,
                    title,
                    cwd: live_cwd,
                    shell_kind,
                } = if handle
                    .tx
                    .send(ActorCmd::GetAgentContext { resp: actx_tx })
                    .await
                    .is_ok()
                {
                    actx_rx.await.unwrap_or(AgentContext {
                        shell_pid: None,
                        title: String::new(),
                        cwd: None,
                        shell_kind: None,
                    })
                } else {
                    AgentContext {
                        shell_pid: None,
                        title: String::new(),
                        cwd: None,
                        shell_kind: None,
                    }
                };
                let effective_cwd = match live_cwd {
                    Some(p) if state.security.is_workspace_path_allowed(&p) => {
                        state.manager.set_cwd(id, p.clone());
                        Some(p)
                    }
                    _ => state
                        .manager
                        .get_cwd(id)
                        .filter(|p| state.security.is_workspace_path_allowed(p)),
                };
                let (workspace, cwd, cwd_id) = match effective_cwd {
                    Some(ref p) => {
                        let full = p.to_string_lossy().into_owned();
                        let name = p
                            .file_name()
                            .and_then(|n| n.to_str())
                            .filter(|s| !s.is_empty())
                            .map_or_else(|| full.clone(), String::from);
                        (Some(name), Some(full), Some(short_cwd_hash(p)))
                    }
                    None => (Some("Remote".to_string()), None, None),
                };

                let probe = process_probe_cache().clone();
                let agent = tokio::task::spawn_blocking(move || {
                    let osc = (!title.trim().is_empty()).then_some(title.as_str());
                    match shell_pid {
                        Some(pid) => probe.detect_for_shell(pid, osc),
                        None => oxidite_pty::agent_detect::detect_agent_from_argv_and_title(
                            None, None, osc,
                        ),
                    }
                })
                .await
                .ok()
                .flatten();

                let custom_label = state.manager.get_label(id);
                let active_agent = agent.map(|a| a.id().to_string());
                let agent_label = agent.map(|a| a.label().to_string());
                list.push(SessionInfo {
                    id: id.to_string(),
                    state: sess_state,
                    label: Some(
                        custom_label
                            .clone()
                            .unwrap_or_else(|| format!("session-{}", &id.to_string()[..8])),
                    ),
                    custom_label: custom_label.is_some(),
                    workspace,
                    cwd,
                    cwd_id,
                    home_dir: home_dir.clone(),
                    active_agent,
                    agent_label,
                    shell_kind: shell_kind.map(String::from),
                    owner_node_id: Some(state.node_id.clone()),
                    is_local: Some(true),
                    adoptable: None,
                    node_status: Some(cluster_adoption::NodeHealth::Online),
                });
            }
        }
    }

    if let Some(pg_pool) = state.devices.pg_pool() {
        let mut overlays = std::collections::HashMap::new();
        for item in &list {
            overlays.insert(
                item.id.clone(),
                cluster_adoption::LocalSessionOverlay {
                    cwd: item.cwd.clone(),
                    active_agent: item.active_agent.clone(),
                    agent_label: item.agent_label.clone(),
                },
            );
        }
        if let Ok(cluster_rows) = cluster_adoption::list_cluster_sessions(
            pg_pool,
            &state.node_id,
            Some(&user_id),
            is_admin,
            &overlays,
        )
        .await
        {
            for cr in cluster_rows {
                if let Some(local) = list.iter_mut().find(|s| s.id == cr.id) {
                    local.adoptable = Some(cr.adoptable);
                    local.node_status = Some(cr.node_status);
                } else if !cr.is_local {
                    list.push(SessionInfo {
                        id: cr.id.clone(),
                        state: if matches!(cr.node_status, cluster_adoption::NodeHealth::Orphaned) {
                            SessionState::Detached
                        } else {
                            SessionState::Running
                        },
                        label: Some(format!(
                            "session-{}",
                            cr.id.chars().take(8).collect::<String>()
                        )),
                        custom_label: false,
                        workspace: Some(cr.owner_node_id.clone()),
                        cwd: cr.cwd,
                        cwd_id: None,
                        home_dir: None,
                        active_agent: cr.active_agent,
                        agent_label: cr.agent_label,
                        shell_kind: None,
                        owner_node_id: Some(cr.owner_node_id),
                        is_local: Some(false),
                        adoptable: Some(cr.adoptable),
                        node_status: Some(cr.node_status),
                    });
                }
            }
        }
    }

    list
}

async fn list_sessions(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<ListSessionsQuery>,
) -> Result<Response, api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "sessions_list");
    if !state.rate_limiter.check_limit(
        &rl_key,
        state.security.rate_limit_per_minute,
        Duration::from_secs(60),
    ) {
        return Err(api_error::ApiError::rate_limited(
            "Rate limit exceeded on sessions endpoint",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    authz::authorize(&principal, authz::Action::ListSessions)?;
    let mut list = collect_sessions(&state, &principal).await;

    if let Some(ref st_filter) = query.state {
        let target = st_filter.trim().to_ascii_lowercase();
        if !target.is_empty() {
            list.retain(|s| s.state.name().to_ascii_lowercase() == target);
        }
    }
    if let Some(ref nid) = query.node_id {
        let target = nid.trim();
        if !target.is_empty() {
            list.retain(|s| s.owner_node_id.as_deref() == Some(target));
        }
    }
    if let Some(ref q) = query.q {
        let needle = q.trim().to_ascii_lowercase();
        if !needle.is_empty() {
            list.retain(|s| {
                s.id.to_ascii_lowercase().contains(&needle)
                    || s.label
                        .as_deref()
                        .is_some_and(|v| v.to_ascii_lowercase().contains(&needle))
                    || s.workspace
                        .as_deref()
                        .is_some_and(|v| v.to_ascii_lowercase().contains(&needle))
                    || s.cwd
                        .as_deref()
                        .is_some_and(|v| v.to_ascii_lowercase().contains(&needle))
                    || s.active_agent
                        .as_deref()
                        .is_some_and(|v| v.to_ascii_lowercase().contains(&needle))
                    || s.agent_label
                        .as_deref()
                        .is_some_and(|v| v.to_ascii_lowercase().contains(&needle))
            });
        }
    }

    Ok(api_error::paginated_json_response(
        list,
        query.limit,
        query.offset,
        query.envelope.unwrap_or(false),
    ))
}

pub(crate) async fn authorize_rest_bearer(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<String, StatusCode> {
    authorize_session_rest(state, headers).await
}

async fn authorize_session_rest(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<String, StatusCode> {
    authz::authenticate_bearer(state, headers)
        .await
        .map(|p| p.user_id)
        .map_err(|e| e.status)
}

const MAX_ATTACHMENT_BYTES: usize = 25 * 1024 * 1024;
const ATTACHMENT_TTL_SECS: u64 = 24 * 60 * 60;

#[derive(Serialize)]
pub struct AttachmentUploadResponse {
    pub path: String,
    pub filename: String,
    pub size: usize,
    pub mime: String,
}

fn decode_percent_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn sanitize_attachment_filename(raw: &str) -> String {
    let decoded = decode_percent_utf8(raw.trim());
    let base = decoded
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("attachment.bin")
        .trim();
    let mut clean: String = base
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .map(|c| if c.is_whitespace() { '_' } else { c })
        .collect();
    while clean.starts_with('.') {
        clean.remove(0);
    }
    clean = clean.replace("..", ".");
    if clean.is_empty() {
        return "attachment.bin".to_string();
    }
    if clean.chars().count() > 96 {
        let ext = std::path::Path::new(&clean)
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.len() <= 12)
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let stem_budget = 96usize.saturating_sub(ext.chars().count());
        let stem: String = clean.chars().take(stem_budget).collect();
        return format!("{stem}{ext}");
    }
    clean
}

fn attachments_root_dir() -> std::path::PathBuf {
    if let Ok(custom) = std::env::var("OXIDITE_ATTACHMENTS_DIR")
        && !custom.trim().is_empty()
    {
        return std::path::PathBuf::from(custom.trim());
    }
    std::env::temp_dir().join("oxidite-attachments")
}

fn prune_stale_attachments(root: &std::path::Path) {
    let cutoff = std::time::SystemTime::now()
        .checked_sub(Duration::from_secs(ATTACHMENT_TTL_SECS))
        .unwrap_or(std::time::UNIX_EPOCH);
    let Ok(session_dirs) = std::fs::read_dir(root) else {
        return;
    };
    for dir_entry in session_dirs.flatten().take(64) {
        let dir_path = dir_entry.path();
        if !dir_path.is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&dir_path) else {
            continue;
        };
        let mut remaining = 0usize;
        for f in files.flatten().take(256) {
            let p = f.path();
            let expired = f
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .is_some_and(|mtime| mtime < cutoff);
            if expired {
                let _ = std::fs::remove_file(&p);
            } else {
                remaining += 1;
            }
        }
        if remaining == 0 {
            let _ = std::fs::remove_dir(&dir_path);
        }
    }
}

/// Saves a dropped desktop file, pasted screenshot, or mobile attachment into an isolated host
/// directory (never inside `~/.oxidite`) and returns its canonical host path so the terminal or
/// coding agent can read it directly.
async fn upload_session_attachment_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Path(session_id_str): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<AttachmentUploadResponse>, api_error::ApiError> {
    let rl_key =
        security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "session_attachment");
    if !state
        .rate_limiter
        .check_limit(&rl_key, 30, Duration::from_secs(60))
    {
        return Err(api_error::ApiError::rate_limited(
            "Too many file uploads; retry shortly",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    let sid = session_id_str
        .parse::<SessionId>()
        .map_err(|_| api_error::ApiError::bad_request("Invalid session UUID"))?;
    let owner_matches = state.auth.is_session_owner(sid, &principal.user_id);
    authz::authorize(&principal, authz::Action::ManageSession { owner_matches })?;
    if state.manager.get(sid).is_none() {
        return Err(api_error::ApiError::not_found("Session not found"));
    }
    if body.is_empty() {
        return Err(api_error::ApiError::bad_request(
            "Attachment body cannot be empty",
        ));
    }
    if body.len() > MAX_ATTACHMENT_BYTES {
        return Err(api_error::ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            api_error::ApiErrorCode::PayloadTooLarge,
            "Attachment exceeds 25 MiB limit",
        ));
    }

    let raw_name = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("attachment.bin");
    let filename = sanitize_attachment_filename(raw_name);
    let mime = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or(s).trim().to_string())
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .unwrap_or_else(|| "application/octet-stream".to_string());

    let short_sid: String = sid.to_string().chars().take(8).collect();
    let ts_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let nonce: u32 = rand::random();
    let stored_name = format!("{ts_ms}-{nonce:08x}-{filename}");
    let size = body.len();
    let data = body.to_vec();

    let saved_path = tokio::task::spawn_blocking(move || -> std::io::Result<std::path::PathBuf> {
        use std::io::Write;
        let root = attachments_root_dir();
        std::fs::create_dir_all(&root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
        }
        prune_stale_attachments(&root);

        let session_dir = root.join(&short_sid);
        std::fs::create_dir_all(&session_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&session_dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let target = session_dir.join(&stored_name);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&target)?;
        file.write_all(&data)?;
        Ok(security::canonical_clean_path(&target).unwrap_or(target))
    })
    .await
    .map_err(|_| api_error::ApiError::internal("Attachment storage worker panicked"))?
    .map_err(|e| api_error::ApiError::internal(format!("Failed saving attachment: {e}")))?;

    Ok(Json(AttachmentUploadResponse {
        path: saved_path.to_string_lossy().into_owned(),
        filename,
        size,
        mime,
    }))
}

async fn suspend_session_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Path(session_id_str): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "session_op");
    if !state.rate_limiter.check_limit(
        &rl_key,
        state.security.rate_limit_per_minute,
        Duration::from_secs(60),
    ) {
        return Err(api_error::ApiError::rate_limited(
            "Rate limit exceeded on session operation",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    let sid = session_id_str
        .parse::<SessionId>()
        .map_err(|_| api_error::ApiError::bad_request("Invalid session UUID"))?;
    let owner_matches = state.auth.is_session_owner(sid, &principal.user_id);
    authz::authorize(&principal, authz::Action::ManageSession { owner_matches })?;
    if let Some(handle) = state.manager.get(sid) {
        let _ = handle.tx.send(ActorCmd::Detach { client_id: None }).await;
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(api_error::ApiError::not_found("Session not found"))
    }
}

#[derive(Deserialize)]
pub struct RenameSessionRequest {
    pub label: String,
}

#[derive(Serialize)]
pub struct RenameSessionResponse {
    pub id: String,
    /// The label every client should now show (the default name when the custom one was cleared).
    pub label: String,
    pub custom_label: bool,
}

/// `PATCH /api/v1/sessions/:id` with `{label}`: sets the session's display name for every device.
/// A blank label restores the default name. Only the session owner (or an admin) may rename.
async fn rename_session_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Path(session_id_str): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<RenameSessionRequest>,
) -> Result<Json<RenameSessionResponse>, api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "session_rename");
    if !state
        .rate_limiter
        .check_limit(&rl_key, 60, Duration::from_secs(60))
    {
        return Err(api_error::ApiError::rate_limited(
            "Rate limit exceeded on session rename",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    let sid = session_id_str
        .parse::<SessionId>()
        .map_err(|_| api_error::ApiError::bad_request("Invalid session UUID"))?;
    let owner_matches = state.auth.is_session_owner(sid, &principal.user_id);
    authz::authorize(&principal, authz::Action::ManageSession { owner_matches })?;
    // Bound the request before sanitizing: a label is at most 64 characters, so anything far
    // beyond that is not a rename.
    if payload.label.len() > 1024 {
        return Err(api_error::ApiError::bad_request("Label is too long"));
    }
    let stored = state
        .manager
        .set_label(sid, &payload.label)
        .map_err(|_| api_error::ApiError::not_found("Session not found"))?;
    Ok(Json(RenameSessionResponse {
        id: sid.to_string(),
        label: stored
            .clone()
            .unwrap_or_else(|| format!("session-{}", &sid.to_string()[..8])),
        custom_label: stored.is_some(),
    }))
}

async fn kill_session_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Path(session_id_str): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "session_op");
    if !state.rate_limiter.check_limit(
        &rl_key,
        state.security.rate_limit_per_minute,
        Duration::from_secs(60),
    ) {
        return Err(api_error::ApiError::rate_limited(
            "Rate limit exceeded on session operation",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    let sid = session_id_str
        .parse::<SessionId>()
        .map_err(|_| api_error::ApiError::bad_request("Invalid session UUID"))?;
    let owner_matches = state.auth.is_session_owner(sid, &principal.user_id);
    authz::authorize(&principal, authz::Action::ManageSession { owner_matches })?;
    if let Some(handle) = state.manager.get(sid) {
        let _ = handle.tx.send(ActorCmd::Kill).await;
        state.manager.remove(sid);
        state.manager.remove_cwd(sid);
        state.auth.remove_session_owner(sid);
        if let Ok(Some(owner)) = state.directory.lookup(sid).await
            && owner.node == state.node_id
        {
            let _ = state
                .directory
                .release(oxidite_directory::Lease {
                    session: sid,
                    node: state.node_id.clone(),
                    fencing_token: owner.fencing_token,
                    expires_at: std::time::Instant::now(),
                })
                .await;
        }
        if let Some(pg_pool) = state.devices.pg_pool() {
            let _ =
                cluster_adoption::mark_session_exited(pg_pool, &sid.to_string(), &state.node_id)
                    .await;
        }
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(api_error::ApiError::not_found("Session not found"))
    }
}

#[derive(Deserialize, Default)]
pub struct ListNodesQuery {
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub healthy: Option<bool>,
    pub q: Option<String>,
    pub envelope: Option<bool>,
}

/// Cluster peers known to this gateway; a single-node deployment reports only itself.
async fn collect_nodes(state: &AppState) -> Vec<cluster_adoption::ClusterNodeInfo> {
    let local = || {
        vec![cluster_adoption::ClusterNodeInfo {
            node_id: state.node_id.clone(),
            peer_url: "local".to_string(),
            healthy: true,
            is_self: true,
        }]
    };
    match state.devices.pg_pool() {
        Some(pg_pool) => {
            match cluster_adoption::list_cluster_nodes(pg_pool, &state.node_id).await {
                Ok(list) if !list.is_empty() => list,
                _ => local(),
            }
        }
        None => local(),
    }
}

async fn list_nodes_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<ListNodesQuery>,
) -> Result<Response, api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), &headers, "nodes_list");
    if !state.rate_limiter.check_limit(
        &rl_key,
        state.security.rate_limit_per_minute,
        Duration::from_secs(60),
    ) {
        return Err(api_error::ApiError::rate_limited(
            "Rate limit exceeded on nodes endpoint",
        ));
    }
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    authz::authorize(&principal, authz::Action::ViewClusterNodes)?;

    let mut nodes = collect_nodes(&state).await;

    if let Some(h) = query.healthy {
        nodes.retain(|n| n.healthy == h);
    }
    if let Some(ref q) = query.q {
        let needle = q.trim().to_ascii_lowercase();
        if !needle.is_empty() {
            nodes.retain(|n| {
                n.node_id.to_ascii_lowercase().contains(&needle)
                    || n.peer_url.to_ascii_lowercase().contains(&needle)
            });
        }
    }

    Ok(api_error::paginated_json_response(
        nodes,
        query.limit,
        query.offset,
        query.envelope.unwrap_or(false),
    ))
}

async fn ws_handler(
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

    let origin = headers.get(header::ORIGIN).and_then(|h| h.to_str().ok());
    if !is_ws_origin_allowed(&state, peer_opt, &headers) {
        AuditLogger::record(AuditEvent::SecurityViolation {
            reason: "Rejected WebSocket upgrade: unauthorized origin",
            remote_ip: origin.unwrap_or("unknown"),
        });
        return StatusCode::FORBIDDEN.into_response();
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
    let mut current_tx: Option<mpsc::Sender<ActorCmd>> = None;
    let mut pending_ssh_sid: Option<SessionId> = None;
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
        std::result::Result<oxidite_ssh::SshBackend, String>,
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

    loop {
        let msg = tokio::select! {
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
                    ssh_hostkey_reply = None;
                    ssh_auth_reply = None;
                    match res {
                        Ok(backend) => {
                            state
                                .manager
                                .create_with_backend(sid, size, Box::new(backend));
                            let _ = state
                                .directory
                                .claim(sid, state.node_id.clone(), lease_keeper::SESSION_LEASE_TTL)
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
                                backend_kind: "ssh",
                                user: &user_id,
                            });
                            current_session = Some(sid);
                            let _ = server_tx.send(ServerMsg::Created { session: sid }).await;
                        }
                        Err(message) => {
                            // A rejected SSH host key or credential is a backend failure, not a
                            // gateway auth failure: `Unauthorized` makes the web client discard the
                            // user's gateway device token and re-prompt for unlock.
                            let _ = server_tx
                                .send(ServerMsg::Error {
                                    code: ErrorCode::BackendError,
                                    message,
                                })
                                .await;
                        }
                    }
                } else if let Ok(mut superseded) = res {
                    let _ = oxidite_session::Backend::kill(&mut superseded).await;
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
            if matches!(
                client_msg,
                ClientMsg::TakeoverWriter
                    | ClientMsg::Input(_)
                    | ClientMsg::Resize(_)
                    | ClientMsg::Ack { .. }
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
                if !is_admin && active_user_sessions >= state.security.max_sessions_per_user {
                    let _ = server_tx
                        .send(ServerMsg::Error {
                            code: ErrorCode::BackendError,
                            message: format!(
                                "Maximum session limit ({}) reached",
                                state.security.max_sessions_per_user
                            ),
                        })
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
                                oxidite_pty::ShellError::PowerShellUnavailable => {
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
                                    // Not `Unauthorized`: that code makes the web client drop the
                                    // user's gateway token, but only the SSH key path was rejected.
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

                        let sid = oxidite_proto::SessionId::new_v4();
                        pending_ssh_sid = Some(sid);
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
                            ))) = dtx.send((sid, size, res)).await
                            {
                                let _ = oxidite_session::Backend::kill(&mut backend).await;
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
                    current_tx = Some(handle.tx.clone());

                    let (resp_tx, resp_rx) = oneshot::channel();
                    if handle
                        .tx
                        .send(ActorCmd::Attach {
                            mode: actual_mode,
                            last_offset,
                            client_id: Some(client_id),
                            resp: resp_tx,
                        })
                        .await
                        .is_ok()
                    {
                        if let Ok(mut attach_res) = resp_rx.await {
                            AuditLogger::record(AuditEvent::SessionAttached {
                                session_id: &session.to_string(),
                                mode: match actual_mode {
                                    oxidite_proto::AttachMode::Writer => "writer",
                                    oxidite_proto::AttachMode::Viewer => "viewer",
                                },
                                user: &user_id,
                            });

                            let _ = server_tx
                                .send(ServerMsg::Attached {
                                    session,
                                    mode: actual_mode,
                                    start: attach_res.start.clone(),
                                    client_id: Some(client_id.to_string()),
                                })
                                .await;

                            if let Some(snap) = attach_res.snapshot {
                                let _ = server_tx
                                    .send(ServerMsg::Snapshot {
                                        offset: attach_res.current_offset,
                                        bytes: snap,
                                    })
                                    .await;
                            } else {
                                for chunk in attach_res.replay_chunks {
                                    let _ = server_tx
                                        .send(ServerMsg::Output {
                                            offset: last_offset.unwrap_or(0),
                                            bytes: chunk,
                                        })
                                        .await;
                                }
                            }

                            if let Some(prev) = session_forward_task.take() {
                                prev.abort();
                            }
                            let stx = server_tx.clone();
                            let lag_sid = session;
                            let lag_handle = handle.tx.clone();
                            let lag_cid = client_id;
                            session_forward_task = Some(tokio::spawn(async move {
                                loop {
                                    match attach_res.rx.recv().await {
                                        Ok(smsg) => {
                                            if stx.send(smsg).await.is_err() {
                                                break;
                                            }
                                        }
                                        Err(tokio::sync::broadcast::error::RecvError::Lagged(
                                            skipped,
                                        )) => {
                                            tracing::warn!(
                                                session = %lag_sid,
                                                skipped,
                                                "client broadcast receiver lagged; sending resync snapshot"
                                            );
                                            // Re-attach preserving existing writer/viewer privilege
                                            // instead of stealing active_writer or dropping output.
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
                                                if stx
                                                    .send(ServerMsg::Snapshot {
                                                        offset: resync.current_offset,
                                                        bytes: snap,
                                                    })
                                                    .await
                                                    .is_err()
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
                                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                            break;
                                        }
                                    }
                                }
                            }));
                        }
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
                    let pg = pg_pool.clone();
                    let node_id = state.node_id.clone();
                    let epoch = target.lease_epoch;
                    pending_ssh_sid = Some(session);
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
                        if res.is_ok() {
                            let _ = cluster_adoption::finalize_adoption(
                                &pg,
                                &session.to_string(),
                                &node_id,
                                epoch,
                            )
                            .await;
                        } else {
                            let _ = cluster_adoption::mark_session_exited_fenced(
                                &pg,
                                &session.to_string(),
                                &node_id,
                                epoch,
                            )
                            .await;
                        }
                        if let Err(tokio::sync::mpsc::error::SendError((_, _, Ok(mut backend)))) =
                            dtx.send((session, adopt_size, res)).await
                        {
                            let _ = oxidite_session::Backend::kill(&mut backend).await;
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
                if matches!(shared_access, Some((_, oxidite_proto::AttachMode::Viewer))) {
                    let _ = server_tx
                        .send(ServerMsg::Error {
                            code: ErrorCode::Unauthorized,
                            message: "Read-only share links cannot resize the terminal".into(),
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
                let _ = server_tx.send(ServerMsg::Pong { nonce }).await;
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
                    state.auth.remove_session_owner(sid);
                    if let Some(ref tx) = current_tx {
                        let _ = tx.send(ActorCmd::Kill).await;
                    }
                    state.manager.remove(sid);
                    state.manager.remove_cwd(sid);
                    if let Ok(Some(owner)) = state.directory.lookup(sid).await
                        && owner.node == state.node_id
                    {
                        let _ = state
                            .directory
                            .release(oxidite_directory::Lease {
                                session: sid,
                                node: state.node_id.clone(),
                                fencing_token: owner.fencing_token,
                                expires_at: std::time::Instant::now(),
                            })
                            .await;
                    }
                    if let Some(pg_pool) = state.devices.pg_pool() {
                        let _ = cluster_adoption::mark_session_exited(
                            pg_pool,
                            &sid.to_string(),
                            &state.node_id,
                        )
                        .await;
                    }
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
