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
mod ws;

use axum::{
    Json, Router,
    extract::{Path, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::{self, Next},
    response::Response,
    routing::{delete, get, patch, post},
};
use oxidite_proto::{AttachMode, PROTOCOL_VERSION, SessionId, SessionState};
use oxidite_session::{
    actor::{ActorCmd, AgentContext},
    manager::SessionManager,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

fn process_probe_cache() -> &'static Arc<oxidite_pty::agent_detect::ProcessProbeCache> {
    static PROBE: OnceLock<Arc<oxidite_pty::agent_detect::ProcessProbeCache>> = OnceLock::new();
    PROBE.get_or_init(|| Arc::new(oxidite_pty::agent_detect::ProcessProbeCache::default()))
}

pub(crate) fn graceful_shutdown_notify() -> &'static Arc<tokio::sync::Notify> {
    static SHUTDOWN: OnceLock<Arc<tokio::sync::Notify>> = OnceLock::new();
    SHUTDOWN.get_or_init(|| Arc::new(tokio::sync::Notify::new()))
}

pub(crate) fn origin_policy_for(state: &AppState) -> origin_guard::OriginPolicy {
    origin_guard::OriginPolicy::from_csv(&state.security.allowed_origins.join(","))
}

fn enforce_peer_rate_limit(
    state: &AppState,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: &HeaderMap,
    bucket: &str,
    message: &str,
) -> Result<(), api_error::ApiError> {
    let rl_key = security::rate_limit_key_for_peer(peer.map(|c| c.0), headers, bucket);
    if !state.rate_limiter.check_limit(
        &rl_key,
        state.security.rate_limit_per_minute,
        Duration::from_secs(60),
    ) {
        return Err(api_error::ApiError::rate_limited(message));
    }
    Ok(())
}

pub(crate) fn is_request_origin_allowed(
    security: &SecurityConfig,
    policy: &origin_guard::OriginPolicy,
    peer: Option<std::net::SocketAddr>,
    headers: &HeaderMap,
    origin_str: &str,
) -> bool {
    if policy.is_origin_str_allowed(origin_str) {
        return true;
    }

    let lower = origin_str.to_ascii_lowercase();
    if lower.contains(".ts.net")
        || (security::is_proxied_request(headers) && lower.contains("tauri.localhost"))
    {
        return false;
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

    security.is_origin_allowed_for_host(Some(origin_str), host)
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
    let cors_policy = Arc::new(origin_policy_for(&state));
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(move |origin, request_parts| {
            let Some(origin_str) = origin.to_str().ok() else {
                return false;
            };
            let peer = request_parts
                .extensions
                .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
                .map(|c| c.0);
            is_request_origin_allowed(
                &cors_sec,
                &cors_policy,
                peer,
                &request_parts.headers,
                origin_str,
            )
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
            .route(
                "/runtime/shell-profiles",
                get(runtime_shell_profiles_handler),
            )
            .route("/runtime/device-hint", get(runtime_device_hint_handler))
            .route("/runtime/open-console", post(runtime_open_console_handler))
            .route(
                "/settings",
                get(settings::get_settings_handler).put(settings::put_settings_handler),
            )
            .route("/fs/list", get(fs_list_handler))
            .route("/fs/read", get(fs_read_handler))
            .route("/fs/raw", get(fs_raw_handler))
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
        .route("/ws", get(ws::ws_handler))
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
    enforce_peer_rate_limit(
        &state,
        peer,
        &headers,
        "devices_list",
        "Rate limit exceeded on devices endpoint",
    )?;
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
    enforce_peer_rate_limit(
        &state,
        peer,
        &headers,
        "overview",
        "Rate limit exceeded on overview endpoint",
    )?;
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
    let cwd = git_api::resolve_session_cwd(&state, &user_id, q.session.as_deref())
        .await?
        .ok_or(StatusCode::FORBIDDEN)?;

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

async fn resolve_readable_workspace_file(
    state: &AppState,
    peer: Option<std::net::SocketAddr>,
    headers: &HeaderMap,
    q: &FsListQuery,
) -> Result<std::path::PathBuf, StatusCode> {
    let user_id = git_api::check_auth(state, peer, headers).await?;
    let raw = q
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(StatusCode::BAD_REQUEST)?;
    if security::has_ntfs_ads(raw) {
        return Err(StatusCode::FORBIDDEN);
    }
    let cwd = git_api::resolve_session_cwd(state, &user_id, q.session.as_deref())
        .await?
        .ok_or(StatusCode::FORBIDDEN)?;
    let raw_owned = raw.to_string();
    let sec = state.security.clone();
    tokio::task::spawn_blocking(move || -> Result<std::path::PathBuf, StatusCode> {
        let p = std::path::PathBuf::from(raw_owned);
        let candidate = if p.is_absolute() { p } else { cwd.join(p) };
        let canon = security::canonical_clean_path(&candidate).ok_or(StatusCode::NOT_FOUND)?;
        if !sec.is_workspace_path_allowed(&canon) {
            return Err(StatusCode::FORBIDDEN);
        }
        if !canon.is_file() {
            return Err(StatusCode::BAD_REQUEST);
        }
        Ok(canon)
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

async fn fs_read_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<FsListQuery>,
) -> Result<Json<FsReadResponse>, StatusCode> {
    const MAX_PREVIEW_BYTES: usize = 256 * 1024;
    let canon = resolve_readable_workspace_file(&state, peer.map(|c| c.0), &headers, &q).await?;
    let res = tokio::task::spawn_blocking(move || -> Result<FsReadResponse, StatusCode> {
        use std::io::Read;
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

async fn fs_raw_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<FsListQuery>,
) -> Result<axum::response::Response, StatusCode> {
    const MAX_RAW_IMAGE_BYTES: usize = 10 * 1024 * 1024;
    let canon = resolve_readable_workspace_file(&state, peer.map(|c| c.0), &headers, &q).await?;
    let ext = canon
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let content_type = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE),
    };
    let bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, StatusCode> {
        use std::io::Read;
        let file = std::fs::File::open(&canon).map_err(|_| StatusCode::FORBIDDEN)?;
        let mut buf = Vec::new();
        file.take((MAX_RAW_IMAGE_BYTES + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        if buf.len() > MAX_RAW_IMAGE_BYTES {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        Ok(buf)
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)??;

    let mut resp = axum::response::Response::new(axum::body::Body::from(bytes));
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static(content_type),
    );
    resp.headers_mut().insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        axum::http::HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(resp)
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
    enforce_peer_rate_limit(
        &state,
        peer,
        &headers,
        "runtime_shells",
        "Rate limit exceeded on runtime shells endpoint",
    )?;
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

async fn runtime_shell_profiles_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
) -> Result<Json<Vec<oxidite_proto::ShellProfileInfo>>, api_error::ApiError> {
    enforce_peer_rate_limit(
        &state,
        peer,
        &headers,
        "runtime_shells",
        "Rate limit exceeded on runtime shells endpoint",
    )?;
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    authz::authorize(&principal, authz::Action::AccessWorkspace)?;

    if !state.security.is_local_pty_allowed() {
        return Ok(Json(Vec::new()));
    }
    let detected = tokio::task::spawn_blocking(oxidite_pty::detect_shell_profiles)
        .await
        .unwrap_or_default();
    let profiles = detected
        .into_iter()
        .enumerate()
        .map(|(idx, p)| oxidite_proto::ShellProfileInfo {
            id: p.id,
            label: p.label,
            kind: p.kind,
            shortcut: (idx < 9).then(|| format!("Ctrl+Alt+{}", idx + 1)),
            is_default: p.is_default,
        })
        .collect();
    Ok(Json(profiles))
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
    enforce_peer_rate_limit(
        &state,
        peer,
        &headers,
        "sessions_list",
        "Rate limit exceeded on sessions endpoint",
    )?;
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
/// A stalled upload is dropped after this long without receiving any body bytes.
const ATTACHMENT_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Hard ceiling for a whole upload, so a trickling client cannot hold a request open forever.
const ATTACHMENT_TOTAL_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Reads a request body into memory, bounded in size and time. The timeout is per chunk (idle)
/// rather than for the whole body, so a slow but steady uplink can finish a large upload.
async fn read_body_with_idle_timeout(
    body: axum::body::Body,
    max_bytes: usize,
    idle: Duration,
    total: Duration,
) -> Result<Vec<u8>, api_error::ApiError> {
    use futures_util::StreamExt as _;
    let timed_out = || {
        api_error::ApiError::new(
            StatusCode::REQUEST_TIMEOUT,
            api_error::ApiErrorCode::BadRequest,
            "Attachment upload timed out",
        )
    };
    let deadline = tokio::time::Instant::now() + total;
    let mut stream = body.into_data_stream();
    let mut out: Vec<u8> = Vec::new();
    loop {
        let wait = idle.min(deadline.saturating_duration_since(tokio::time::Instant::now()));
        match tokio::time::timeout(wait, stream.next()).await {
            Err(_) => return Err(timed_out()),
            Ok(None) => return Ok(out),
            Ok(Some(Err(_))) => {
                return Err(api_error::ApiError::bad_request(
                    "Failed to read attachment body",
                ));
            }
            Ok(Some(Ok(chunk))) => {
                if out.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(api_error::ApiError::new(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        api_error::ApiErrorCode::PayloadTooLarge,
                        "Attachment exceeds 25 MiB limit",
                    ));
                }
                out.extend_from_slice(&chunk);
            }
        }
    }
}

async fn upload_session_attachment_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Path(session_id_str): Path<String>,
    headers: HeaderMap,
    body: axum::body::Body,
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
    if let Some(len) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<usize>().ok())
        && len > MAX_ATTACHMENT_BYTES
    {
        return Err(api_error::ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            api_error::ApiErrorCode::PayloadTooLarge,
            "Attachment exceeds 25 MiB limit",
        ));
    }
    let body = read_body_with_idle_timeout(
        body,
        MAX_ATTACHMENT_BYTES,
        ATTACHMENT_IDLE_TIMEOUT,
        ATTACHMENT_TOTAL_TIMEOUT,
    )
    .await?;
    if body.is_empty() {
        return Err(api_error::ApiError::bad_request(
            "Attachment body cannot be empty",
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
    let data = body;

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
    enforce_peer_rate_limit(
        &state,
        peer,
        &headers,
        "session_op",
        "Rate limit exceeded on session operation",
    )?;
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

pub(crate) async fn cleanup_killed_session(
    state: &AppState,
    sid: SessionId,
    tx: Option<&mpsc::Sender<ActorCmd>>,
) {
    if let Some(tx) = tx {
        let _ = tx.send(ActorCmd::Kill).await;
    }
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
            cluster_adoption::mark_session_exited(pg_pool, &sid.to_string(), &state.node_id).await;
    }
}

async fn kill_session_handler(
    State(state): State<AppState>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Path(session_id_str): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, api_error::ApiError> {
    enforce_peer_rate_limit(
        &state,
        peer,
        &headers,
        "session_op",
        "Rate limit exceeded on session operation",
    )?;
    let principal = authz::authenticate_bearer(&state, &headers).await?;
    let sid = session_id_str
        .parse::<SessionId>()
        .map_err(|_| api_error::ApiError::bad_request("Invalid session UUID"))?;
    let owner_matches = state.auth.is_session_owner(sid, &principal.user_id);
    authz::authorize(&principal, authz::Action::ManageSession { owner_matches })?;
    if let Some(handle) = state.manager.get(sid) {
        cleanup_killed_session(&state, sid, Some(&handle.tx)).await;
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
    enforce_peer_rate_limit(
        &state,
        peer,
        &headers,
        "nodes_list",
        "Rate limit exceeded on nodes endpoint",
    )?;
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

#[cfg(test)]
mod upload_body_tests {
    use super::*;
    use std::time::Duration;

    fn paced_body(chunks: usize, gap: Duration, stall_after: bool) -> axum::body::Body {
        let s = futures_util::stream::unfold(0usize, move |i| async move {
            if i < chunks {
                tokio::time::sleep(gap).await;
                Some((
                    Ok::<_, std::io::Error>(axum::body::Bytes::from(vec![b'x'; 1000])),
                    i + 1,
                ))
            } else if stall_after {
                std::future::pending::<()>().await;
                None
            } else {
                None
            }
        });
        axum::body::Body::from_stream(s)
    }

    #[tokio::test]
    async fn slow_but_steady_upload_outlives_the_idle_timeout() {
        // 6 chunks x 80 ms = 480 ms total, longer than the 300 ms idle timeout.
        let body = paced_body(6, Duration::from_millis(80), false);
        let out = read_body_with_idle_timeout(
            body,
            1 << 20,
            Duration::from_millis(300),
            Duration::from_secs(10),
        )
        .await
        .unwrap();
        assert_eq!(out.len(), 6000);
    }

    #[tokio::test]
    async fn stalled_upload_times_out_with_408() {
        let body = paced_body(2, Duration::from_millis(10), true);
        let err = read_body_with_idle_timeout(
            body,
            1 << 20,
            Duration::from_millis(200),
            Duration::from_secs(10),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::REQUEST_TIMEOUT);
    }

    #[tokio::test]
    async fn oversize_upload_is_rejected_with_413() {
        let body = paced_body(5, Duration::from_millis(1), false);
        let err = read_body_with_idle_timeout(
            body,
            2500,
            Duration::from_secs(1),
            Duration::from_secs(10),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::PAYLOAD_TOO_LARGE);
    }
}
