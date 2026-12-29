//! Security controls: CSP headers, Origin checking, audit logging, rate limiting, and limits enforcement.

use axum::{
    extract::Request,
    http::{HeaderValue, header},
    middleware::Next,
    response::Response,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::info;

#[derive(Debug, Clone)]
pub struct SecurityConfig {
    pub allowed_origins: Vec<String>,
    pub allow_non_loopback_pty: bool,
    pub max_message_size: usize,
    pub max_sessions_per_user: usize,
    pub max_replay_buffer: usize,
    pub rate_limit_per_minute: u32,
    pub bind_addr: Option<std::net::SocketAddr>,
    pub workspace_roots: Vec<std::path::PathBuf>,
    pub default_cwd: Option<std::path::PathBuf>,
    pub ssh_key_dir: Option<std::path::PathBuf>,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            allowed_origins: vec![
                "http://localhost:3030".into(),
                "http://127.0.0.1:3030".into(),
            ],
            allow_non_loopback_pty: false,
            max_message_size: 64 * 1024,
            max_sessions_per_user: 10,
            max_replay_buffer: 8 * 1024 * 1024,
            rate_limit_per_minute: 120,
            bind_addr: None,
            workspace_roots: Vec::new(),
            default_cwd: None,
            ssh_key_dir: None,
        }
    }
}

impl SecurityConfig {
    /// Returns whether LocalPty is allowed under this configuration and bind address.
    #[must_use]
    pub fn is_local_pty_allowed(&self) -> bool {
        if self.allow_non_loopback_pty {
            return true;
        }
        match self.bind_addr {
            Some(addr) => addr.ip().is_loopback(),
            None => true,
        }
    }
    #[must_use]
    pub fn is_origin_allowed(&self, origin: Option<&str>) -> bool {
        self.is_origin_allowed_for_host(origin, None)
    }

    #[must_use]
    pub fn is_origin_allowed_for_host(&self, origin: Option<&str>, host: Option<&str>) -> bool {
        match origin {
            None => true, // Same-origin or non-browser client (curl, test runner)
            Some(o) => {
                if self.allowed_origins.iter().any(|allowed| allowed == o) {
                    return true;
                }
                if Self::is_loopback_origin(o) {
                    return true;
                }
                if !self.is_non_loopback()
                    && (o == "http://tauri.localhost" || o == "tauri://localhost")
                {
                    return true;
                }
                if let Some(h) = host.map(str::trim).filter(|h| !h.is_empty()) {
                    if let Some(origin_authority) = Self::origin_authority(o) {
                        if self.is_non_loopback() && !o.starts_with("https://") {
                            return false;
                        }
                        return origin_authority.eq_ignore_ascii_case(h);
                    }
                }
                false
            }
        }
    }

    fn origin_authority(origin: &str) -> Option<&str> {
        let rest = origin
            .strip_prefix("http://")
            .or_else(|| origin.strip_prefix("https://"))?;
        if rest.is_empty()
            || rest.contains('/')
            || rest.contains('?')
            || rest.contains('#')
            || rest.contains('@')
        {
            return None;
        }
        Some(rest)
    }

    fn host_port_matches(authority: &str, name: &str) -> bool {
        authority.eq_ignore_ascii_case(name)
            || (authority.len() > name.len()
                && authority[..name.len()].eq_ignore_ascii_case(name)
                && authority[name.len()..].starts_with(':')
                && {
                    let port = &authority[name.len() + 1..];
                    !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
                })
    }

    fn is_loopback_origin(origin: &str) -> bool {
        let Some(authority) = Self::origin_authority(origin) else {
            return false;
        };
        Self::host_port_matches(authority, "localhost")
            || Self::host_port_matches(authority, "127.0.0.1")
            || Self::host_port_matches(authority, "[::1]")
    }

    #[must_use]
    pub fn is_non_loopback(&self) -> bool {
        matches!(self.bind_addr, Some(addr) if !addr.ip().is_loopback())
    }

    /// Resolves a neutral initial directory for local shells so sessions do not land
    /// in the gateway binary/source directory by default.
    #[must_use]
    pub fn resolve_default_cwd(&self) -> Option<std::path::PathBuf> {
        if let Some(ref custom) = self.default_cwd {
            if let Some(canon) = canonical_clean_dir(custom)
                && self.is_workspace_path_allowed(&canon)
            {
                return Some(canon);
            }
        }
        if let Some(first) = self.workspace_roots.first()
            && let Some(canon) = canonical_clean_dir(first)
        {
            return Some(canon);
        }
        user_home_dir()
            .and_then(|p| canonical_clean_dir(&p))
            .filter(|p| self.is_workspace_path_allowed(p))
    }

    /// Checks whether a canonical filesystem path is allowed as a session workspace directory.
    #[must_use]
    pub fn is_workspace_path_allowed(&self, canonical_path: &std::path::Path) -> bool {
        let candidate = canonical_clean_path(canonical_path)
            .unwrap_or_else(|| strip_win_verbatim_prefix(canonical_path.to_path_buf()));
        if is_sensitive_system_path(&candidate) {
            return false;
        }
        if self.workspace_roots.is_empty() {
            return true;
        }
        self.workspace_roots.iter().any(|root| {
            canonical_clean_path(root)
                .map(|canon_root| candidate.starts_with(&canon_root))
                .unwrap_or(false)
        })
    }

    /// Checks whether a resolved Git repository root is safe to inspect and operate on.
    #[must_use]
    pub fn is_git_root_allowed(&self, repo_root: &std::path::Path) -> bool {
        let canon_root = canonical_clean_path(repo_root)
            .unwrap_or_else(|| strip_win_verbatim_prefix(repo_root.to_path_buf()));
        if canon_root.parent().is_none() || is_sensitive_system_path(&canon_root) {
            return false;
        }
        if let Some(home) = user_home_dir().and_then(|h| canonical_clean_path(&h))
            && canon_root == home
        {
            return false;
        }
        if self.workspace_roots.is_empty() {
            return true;
        }
        self.workspace_roots.iter().any(|root| {
            canonical_clean_path(root)
                .map(|allowed| canon_root.starts_with(&allowed))
                .unwrap_or(false)
        })
    }

    /// Validates whether a server-side SSH private key path may be read for SSH auth,
    /// returning its canonicalized path for `russh` (fixing `~` expansion) while confining keys
    /// strictly to `OXIDITE_SSH_KEY_DIR` (or `~/.ssh` on loopback defaults).
    pub fn validate_ssh_key_path(
        &self,
        raw_path: &str,
    ) -> Result<std::path::PathBuf, &'static str> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() || trimmed.contains('\0') || has_ntfs_ads(trimmed) {
            return Err("SSH private key path is required");
        }
        if self.is_non_loopback() && self.ssh_key_dir.is_none() {
            return Err(
                "Server-side SSH key files require OXIDITE_SSH_KEY_DIR on non-loopback binds",
            );
        }
        let expanded = expand_tilde_path(trimmed);
        let canon_key = std::fs::canonicalize(&expanded)
            .map_err(|_| "SSH key path is not permitted or unavailable")?;
        if !canon_key.is_file() {
            return Err("SSH key path is not permitted or unavailable");
        }
        let allowed_dir = match self.ssh_key_dir {
            Some(ref explicit) => explicit.clone(),
            None => user_home_dir()
                .map(|h| h.join(".ssh"))
                .ok_or("SSH key path is not permitted or unavailable")?,
        };
        let canon_dir = std::fs::canonicalize(&allowed_dir)
            .map_err(|_| "SSH key path is not permitted or unavailable")?;
        if !canon_key.starts_with(&canon_dir) {
            return Err("SSH key path is not permitted or unavailable");
        }
        Ok(strip_win_verbatim_prefix(canon_key))
    }
}

fn strip_win_verbatim_prefix(path: std::path::PathBuf) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return std::path::PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return std::path::PathBuf::from(rest);
        }
    }
    path
}

#[must_use]
pub fn canonical_clean_path(path: &std::path::Path) -> Option<std::path::PathBuf> {
    std::fs::canonicalize(path)
        .ok()
        .map(strip_win_verbatim_prefix)
}

fn canonical_clean_dir(path: &std::path::Path) -> Option<std::path::PathBuf> {
    canonical_clean_path(path).filter(|p| p.is_dir())
}

fn user_home_dir() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(std::path::PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(std::path::PathBuf::from)
    }
}

fn expand_tilde_path(raw: &str) -> std::path::PathBuf {
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
        && let Some(home) = user_home_dir()
    {
        return home.join(rest);
    }
    std::path::PathBuf::from(raw)
}

fn normalize_path_str(p: &std::path::Path) -> String {
    let raw = p.to_string_lossy().replace('\\', "/");
    raw.strip_prefix("//?/")
        .unwrap_or(&raw)
        .to_ascii_lowercase()
}

fn is_sensitive_system_path(path: &std::path::Path) -> bool {
    let norm = normalize_path_str(path);
    #[cfg(windows)]
    {
        let sys_root = std::env::var("SystemRoot")
            .unwrap_or_else(|_| "C:/Windows".to_string())
            .replace('\\', "/")
            .to_ascii_lowercase();
        let prog_data = std::env::var("ProgramData")
            .unwrap_or_else(|_| "C:/ProgramData".to_string())
            .replace('\\', "/")
            .to_ascii_lowercase();
        let blocked = [
            sys_root.as_str(),
            prog_data.as_str(),
            "c:/windows",
            "c:/programdata",
        ];
        if blocked
            .iter()
            .any(|b| norm == *b || norm.starts_with(&format!("{b}/")))
        {
            return true;
        }
    }
    #[cfg(not(windows))]
    {
        let blocked = [
            "/etc", "/proc", "/sys", "/dev", "/boot", "/sbin", "/usr", "/var",
        ];
        if blocked
            .iter()
            .any(|b| norm == *b || norm.starts_with(&format!("{b}/")))
        {
            return true;
        }
    }

    // Never expose Oxidite's own secret store or user credential directories via workspace APIs.
    if let Some(home) = user_home_dir().and_then(|h| canonical_clean_path(&h)) {
        let home_norm = normalize_path_str(&home);
        for secret_dir in [".oxidite", ".ssh", ".gnupg", ".aws"] {
            let blocked_dir = format!("{home_norm}/{secret_dir}");
            if norm == blocked_dir || norm.starts_with(&format!("{blocked_dir}/")) {
                return true;
            }
        }
    }

    for env_key in [
        "OXIDITE_DATA_DIR",
        "OXIDITE_TOKEN_FILE",
        "OXIDITE_DB_PATH",
        "OXIDITE_SETTINGS_PATH",
        "OXIDITE_KNOWN_HOSTS",
    ] {
        if let Ok(raw) = std::env::var(env_key)
            && !raw.trim().is_empty()
        {
            let trimmed = std::path::Path::new(raw.trim());
            let abs = if trimmed.is_absolute() {
                trimmed.to_path_buf()
            } else if let Ok(cwd) = std::env::current_dir() {
                cwd.join(trimmed)
            } else {
                trimmed.to_path_buf()
            };
            let target = canonical_clean_path(&abs).unwrap_or_else(|| {
                if let (Some(parent), Some(name)) = (abs.parent(), abs.file_name())
                    && let Some(canon_parent) = canonical_clean_path(parent)
                {
                    canon_parent.join(name)
                } else {
                    abs
                }
            });
            let target_norm = normalize_path_str(&target);
            if norm == target_norm
                || norm.starts_with(&format!("{target_norm}-"))
                || norm.starts_with(&format!("{target_norm}/"))
            {
                return true;
            }
        }
    }

    false
}

/// Detects Windows NTFS Alternate Data Stream (ADS) suffixes such as `file::$DATA` or `file:stream`.
/// Single colons in filenames are valid on POSIX filesystems and are only restricted on Windows.
#[must_use]
pub fn has_ntfs_ads(raw: &str) -> bool {
    #[cfg(windows)]
    {
        if raw.contains("::") {
            return true;
        }
        // Allow a single leading Windows drive letter colon (e.g. `C:\...`), reject any later `:`.
        let bytes = raw.as_bytes();
        let skip = if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            2
        } else {
            0
        };
        raw[skip..].contains(':')
    }
    #[cfg(not(windows))]
    {
        let _ = raw;
        false
    }
}

/// Constant-time byte comparison for sensitive bearer secrets.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// Constant-time check against the configured gateway master token.
#[must_use]
pub fn is_master_token(presented: &str, configured: &str) -> bool {
    !configured.is_empty() && constant_time_eq(presented.as_bytes(), configured.as_bytes())
}

/// Returns `true` when the request carries reverse-proxy or Tailscale Serve forwarding headers.
///
/// Security invariant: Tailscale Serve connects to `oxidited` over `127.0.0.1`, so local-only
/// privileged endpoints (`POST /api/v1/admin/shutdown`, `GET /metrics`, `device-hint`) MUST reject or
/// authenticate proxied requests rather than trusting loopback peer IP.
#[must_use]
pub fn is_proxied_request(headers: &axum::http::HeaderMap) -> bool {
    headers.contains_key("x-forwarded-for")
        || headers.contains_key("x-forwarded-host")
        || headers.contains_key("x-forwarded-proto")
        || headers.contains_key("x-real-ip")
        || headers.contains_key("forwarded")
        || headers.contains_key("tailscale-user-login")
        || headers.contains_key("tailscale-user-name")
}

/// Extracts a bounded client rate-limit bucket key anchored to the direct TCP peer IP.
/// Only trusts `X-Forwarded-For` / `X-Real-IP` when the direct TCP peer is loopback
/// (e.g. local `tailscale serve` or nginx reverse proxy).
#[must_use]
pub fn rate_limit_key_for_peer(
    peer: Option<std::net::SocketAddr>,
    headers: &axum::http::HeaderMap,
    scope: &str,
) -> String {
    let ip = match peer {
        Some(addr) if addr.ip().is_loopback() => headers
            .get("x-forwarded-for")
            .or_else(|| headers.get("x-real-ip"))
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(',').next_back())
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 64)
            .map(String::from)
            .unwrap_or_else(|| addr.ip().to_string()),
        Some(addr) => addr.ip().to_string(),
        None => "direct".to_string(),
    };
    format!("{scope}:{ip}")
}

/// Extracts a bounded client rate-limit bucket key when no peer `SocketAddr` is available.
/// Ignores untrusted `X-Forwarded-For` headers to prevent spoofing and bucket-table flooding.
#[must_use]
pub fn rate_limit_key(_headers: &axum::http::HeaderMap, scope: &str) -> String {
    format!("{scope}:direct")
}

#[derive(Debug, Clone)]
pub enum AuditEvent<'a> {
    LoginAttempt {
        username: &'a str,
        success: bool,
        remote_ip: &'a str,
    },
    SessionCreated {
        session_id: &'a str,
        backend_kind: &'a str,
        user: &'a str,
    },
    SessionAttached {
        session_id: &'a str,
        mode: &'a str,
        user: &'a str,
    },
    SessionTerminated {
        session_id: &'a str,
        user: &'a str,
    },
    DeviceEnrolled {
        device_id: &'a str,
        user: &'a str,
    },
    DeviceAuthenticated {
        device_id: &'a str,
        user: &'a str,
    },
    SecurityViolation {
        reason: &'a str,
        remote_ip: &'a str,
    },
}

pub struct AuditLogger;

impl AuditLogger {
    pub fn record(event: AuditEvent<'_>) {
        // Invariant: Never log keystrokes, passwords, output bytes, tokens, or private keys.
        match event {
            AuditEvent::LoginAttempt {
                username,
                success,
                remote_ip,
            } => {
                info!(target: "audit", action = "login", username, success, remote_ip);
            }
            AuditEvent::SessionCreated {
                session_id,
                backend_kind,
                user,
            } => {
                info!(target: "audit", action = "create_session", session_id, backend_kind, user);
            }
            AuditEvent::SessionAttached {
                session_id,
                mode,
                user,
            } => {
                info!(target: "audit", action = "attach_session", session_id, mode, user);
            }
            AuditEvent::SessionTerminated { session_id, user } => {
                info!(target: "audit", action = "terminate_session", session_id, user);
            }
            AuditEvent::DeviceEnrolled { device_id, user } => {
                info!(target: "audit", action = "device_enrolled", device_id, user);
            }
            AuditEvent::DeviceAuthenticated { device_id, user } => {
                info!(target: "audit", action = "device_authenticated", device_id, user);
            }
            AuditEvent::SecurityViolation { reason, remote_ip } => {
                info!(target: "audit", action = "security_violation", reason, remote_ip);
            }
        }
    }
}

/// Simple thread-safe sliding window rate limiter.
#[derive(Clone, Default)]
pub struct RateLimiter {
    counts: Arc<Mutex<HashMap<String, Vec<Instant>>>>,
}

impl RateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Checks if a client identifier is within its rate limit for a given window.
    pub fn check_limit(&self, client_id: &str, max_requests: u32, window: Duration) -> bool {
        let mut map = self.counts.lock().unwrap();
        let now = Instant::now();
        if map.len() >= 4096 && !map.contains_key(client_id) {
            map.retain(|_, ts| {
                ts.retain(|&t| now.duration_since(t) < window);
                !ts.is_empty()
            });
            if map.len() >= 4096 {
                if let Some(oldest_key) = map
                    .iter()
                    .min_by_key(|(_, ts)| ts.last().copied().unwrap_or(now))
                    .map(|(k, _)| k.clone())
                {
                    map.remove(&oldest_key);
                }
            }
        }
        let timestamps = map.entry(client_id.to_string()).or_default();
        timestamps.retain(|&t| now.duration_since(t) < window);

        if timestamps.len() as u32 >= max_requests {
            false
        } else {
            timestamps.push(now);
            true
        }
    }
}

pub async fn security_headers_middleware(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    request: Request,
    next: Next,
) -> Response {
    let is_https_proxied = request
        .headers()
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .next()
                .map(str::trim)
                .is_some_and(|p| p.eq_ignore_ascii_case("https"))
        });

    let mut response = next.run(request).await;
    let headers = response.headers_mut();

    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    // Strict no-referrer ensures private Tailscale `.ts.net` hostnames are never sent to external links/CDNs.
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        header::HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        header::HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static("camera=(), microphone=(), geolocation=(), usb=()"),
    );
    if state.security.is_non_loopback() || is_https_proxied {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        );
    }
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; style-src 'self' 'unsafe-inline' https://fonts.googleapis.com; font-src 'self' https://fonts.gstatic.com; img-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'; connect-src 'self' ws: wss:;",
        ),
    );

    response
}

#[cfg(test)]
mod tests {
    use super::SecurityConfig;
    use std::path::Path;

    #[test]
    fn root_directory_is_navigable_workspace_but_never_git_root() {
        let cfg = SecurityConfig::default();
        #[cfg(windows)]
        let root = Path::new("C:\\");
        #[cfg(not(windows))]
        let root = Path::new("/");

        assert!(cfg.is_workspace_path_allowed(root));
        assert!(!cfg.is_git_root_allowed(root));

        #[cfg(windows)]
        assert!(!cfg.is_workspace_path_allowed(Path::new("C:\\Windows\\System32")));
        #[cfg(not(windows))]
        assert!(!cfg.is_workspace_path_allowed(Path::new("/etc")));
    }

    #[test]
    fn rate_limit_key_uses_rightmost_forwarded_ip() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            axum::http::HeaderValue::from_static("1.2.3.4, 203.0.113.9"),
        );
        let loopback: std::net::SocketAddr = "127.0.0.1:43210".parse().unwrap();
        assert_eq!(
            super::rate_limit_key_for_peer(Some(loopback), &headers, "login"),
            "login:203.0.113.9"
        );
    }
}
