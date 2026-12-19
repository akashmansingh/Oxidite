#![allow(dead_code)]
//! Lightweight zero-dependency HTTP/1.1 client for `oxidite-console` talking to the local
//! `oxidited` `/api/v1/*` gateway over loopback TCP.

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct ApiClientError {
    pub code: String,
    pub message: String,
    pub status: u16,
}

impl std::fmt::Display for ApiClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct PaginatedEnvelope<T> {
    pub items: Vec<T>,
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub has_more: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceRecord {
    pub device_id: String,
    pub user_id: String,
    pub label: String,
    pub created_at_secs: u64,
    pub last_seen_at_secs: Option<u64>,
    pub revoked: bool,
    /// Live-socket flag from `GET /api/v1/devices`; `None` when the gateway predates it.
    #[serde(default)]
    pub connected: Option<bool>,
}

/// Exact fleet counts from `GET /api/v1/overview` (absent on gateways that predate it).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct OverviewRecord {
    #[serde(default)]
    pub sessions: OverviewSessions,
    #[serde(default)]
    pub devices: OverviewDevices,
    #[serde(default)]
    pub nodes: OverviewNodes,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct OverviewSessions {
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub running: usize,
    #[serde(default)]
    pub detached: usize,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct OverviewDevices {
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub connected: usize,
    #[serde(default)]
    pub revoked: usize,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct OverviewNodes {
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub healthy: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SessionRecord {
    pub id: String,
    #[serde(default)]
    pub state: serde_json::Value,
    pub label: Option<String>,
    /// True when `label` was chosen by the user (renamed from any device) rather than defaulted.
    #[serde(default)]
    pub custom_label: bool,
    pub workspace: Option<String>,
    pub cwd: Option<String>,
    pub active_agent: Option<String>,
    pub agent_label: Option<String>,
    pub shell_kind: Option<String>,
    pub owner_node_id: Option<String>,
    pub is_local: Option<bool>,
}

impl SessionRecord {
    #[must_use]
    pub fn state_label(&self) -> String {
        if let Some(s) = self.state.as_str() {
            return s.to_string();
        }
        if let Some(obj) = self.state.as_object()
            && let Some((k, _)) = obj.iter().next()
        {
            return k.clone();
        }
        "Running".to_string()
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        let s = self.state_label().to_ascii_lowercase();
        s != "exited" && s != "failed" && s != "detached" && s != "suspended"
    }

    #[must_use]
    pub fn display_name(&self) -> String {
        if self.custom_label
            && let Some(ref l) = self.label
            && !l.trim().is_empty()
        {
            return l.clone();
        }
        if let Some(ref a) = self.agent_label
            && !a.trim().is_empty()
        {
            if let Some(ref w) = self.workspace
                && !w.trim().is_empty()
            {
                return format!("{a} · {w}");
            }
            return a.clone();
        }
        if let Some(ref w) = self.workspace
            && !w.trim().is_empty()
        {
            return w.clone();
        }
        if let Some(ref l) = self.label
            && !l.trim().is_empty()
        {
            return l.clone();
        }
        format!("session-{}", self.id.chars().take(8).collect::<String>())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct NodeRecord {
    pub node_id: String,
    pub peer_url: String,
    pub healthy: bool,
    pub is_self: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceGrantResponse {
    pub grant_id: Option<String>,
    pub grant: String,
    pub expires_in_secs: u64,
    pub share_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GrantStatusResponse {
    pub grant_id: String,
    pub status: String,
    pub expires_in_secs: u64,
    pub device_id: Option<String>,
    pub device_label: Option<String>,
}

#[derive(Debug, Serialize)]
struct GrantBody {
    ttl_secs: u64,
}

#[derive(Debug, Serialize)]
struct RenameBody<'a> {
    label: &'a str,
}

pub fn url_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => {
                use std::fmt::Write;
                let _ = write!(&mut out, "%{b:02X}");
            }
        }
    }
    out
}

fn parse_loopback_host_port(gateway_url: &str) -> Result<(String, u16), ApiClientError> {
    let authority = gateway_url
        .trim()
        .strip_prefix("http://")
        .or_else(|| gateway_url.trim().strip_prefix("https://"))
        .unwrap_or(gateway_url.trim())
        .split('/')
        .next()
        .unwrap_or("127.0.0.1:3030")
        .trim();

    let (host, port_str) = if let Some(rest) = authority.strip_prefix('[') {
        if let Some((bracketed, after)) = rest.split_once(']') {
            let port = after.strip_prefix(':').unwrap_or("3030");
            (bracketed, port)
        } else {
            (authority, "3030")
        }
    } else if authority.matches(':').count() == 1 {
        authority.rsplit_once(':').unwrap_or((authority, "3030"))
    } else {
        // Bare IPv6 (e.g. `::1`) or hostname without port.
        (authority, "3030")
    };

    let connect_host = if host.eq_ignore_ascii_case("localhost") || host == "0.0.0.0" {
        "127.0.0.1".to_string()
    } else if host == "::" {
        "::1".to_string()
    } else {
        host.trim_matches(['[', ']']).to_string()
    };
    let port = port_str.parse::<u16>().unwrap_or(3030);
    Ok((connect_host, port))
}

fn format_socket_host_port(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn decode_chunked_body(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < raw.len() {
        let Some(rel_end) = raw[i..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = String::from_utf8_lossy(&raw[i..i + rel_end]);
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(chunk_len) = usize::from_str_radix(hex, 16) else {
            break;
        };
        i += rel_end + 2;
        if chunk_len == 0 {
            break;
        }
        let end = i.saturating_add(chunk_len).min(raw.len());
        out.extend_from_slice(&raw[i..end]);
        i = end.saturating_add(2).min(raw.len());
    }
    out
}

fn http_request(
    gateway_url: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    json_body: Option<&str>,
) -> Result<(u16, Vec<u8>), ApiClientError> {
    if gateway_url
        .trim()
        .to_ascii_lowercase()
        .starts_with("https://")
    {
        return Err(ApiClientError {
            code: "TLS_UNSUPPORTED".into(),
            message: "oxidite-console expects a local loopback http:// gateway URL".into(),
            status: 0,
        });
    }
    let (host, port) = parse_loopback_host_port(gateway_url)?;
    let addr_text = format_socket_host_port(&host, port);
    let addr: SocketAddr = addr_text.parse().map_err(|e| ApiClientError {
        code: "INVALID_ADDR".into(),
        message: format!("Invalid gateway address {addr_text}: {e}"),
        status: 0,
    })?;

    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_millis(2500)).map_err(|e| {
            ApiClientError {
                code: "GATEWAY_UNREACHABLE".into(),
                message: format!("Cannot reach oxidited at http://{addr} ({e})"),
                status: 0,
            }
        })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

    let body_bytes = json_body.unwrap_or("").as_bytes();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nAccept: application/json\r\nUser-Agent: oxidite-console-native\r\nConnection: close\r\n"
    );
    if let Some(tok) = token
        && !tok.trim().is_empty()
    {
        req.push_str(&format!("Authorization: Bearer {}\r\n", tok.trim()));
    }
    if json_body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
    }
    req.push_str(&format!("Content-Length: {}\r\n\r\n", body_bytes.len()));

    stream
        .write_all(req.as_bytes())
        .and_then(|()| stream.write_all(body_bytes))
        .map_err(|e| ApiClientError {
            code: "WRITE_ERROR".into(),
            message: format!("Failed sending request to gateway: {e}"),
            status: 0,
        })?;

    let mut raw = Vec::with_capacity(4096);
    let _ = stream.take(4 * 1024 * 1024).read_to_end(&mut raw);
    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err(ApiClientError {
            code: "MALFORMED_HTTP".into(),
            message: "Gateway returned an incomplete HTTP response".into(),
            status: 0,
        });
    };

    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);

    let is_chunked = head.lines().any(|l| {
        let low = l.to_ascii_lowercase();
        low.starts_with("transfer-encoding:") && low.contains("chunked")
    });
    let raw_body = &raw[split + 4..];
    let body = if is_chunked {
        decode_chunked_body(raw_body)
    } else {
        raw_body.to_vec()
    };

    if (200..300).contains(&status) {
        return Ok((status, body));
    }

    let text = String::from_utf8_lossy(&body);
    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text)
        && let Some(err_obj) = parsed.get("error")
    {
        let code = err_obj
            .get("code")
            .and_then(|v| v.as_str())
            .unwrap_or("API_ERROR")
            .to_string();
        let message = err_obj
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Gateway rejected request")
            .to_string();
        return Err(ApiClientError {
            code,
            message,
            status,
        });
    }

    Err(ApiClientError {
        code: format!("HTTP_{status}"),
        message: if text.trim().is_empty() {
            format!("Gateway returned HTTP {status}")
        } else {
            text.trim().chars().take(180).collect()
        },
        status,
    })
}

fn http_json<T: for<'de> Deserialize<'de>>(
    gateway_url: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    json_body: Option<&str>,
) -> Result<T, ApiClientError> {
    let (_, body) = http_request(gateway_url, method, path, token, json_body)?;
    serde_json::from_slice(&body).map_err(|e| ApiClientError {
        code: "JSON_PARSE".into(),
        message: format!("Invalid JSON response from {path}: {e}"),
        status: 200,
    })
}

pub fn fetch_devices(
    gateway_url: &str,
    token: Option<&str>,
    limit: usize,
    offset: usize,
    revoked: bool,
    query: &str,
) -> Result<PaginatedEnvelope<DeviceRecord>, ApiClientError> {
    let mut path =
        format!("/api/v1/devices?limit={limit}&offset={offset}&revoked={revoked}&envelope=true");
    let q = query.trim();
    if !q.is_empty() {
        path.push_str("&q=");
        path.push_str(&url_encode_query(q));
    }
    http_json(gateway_url, "GET", &path, token, None)
}

pub fn fetch_sessions(
    gateway_url: &str,
    token: Option<&str>,
    limit: usize,
    offset: usize,
    state_filter: Option<&str>,
    query: &str,
) -> Result<PaginatedEnvelope<SessionRecord>, ApiClientError> {
    let mut path = format!("/api/v1/sessions?limit={limit}&offset={offset}&envelope=true");
    if let Some(st) = state_filter {
        path.push_str("&state=");
        path.push_str(&url_encode_query(st));
    }
    let q = query.trim();
    if !q.is_empty() {
        path.push_str("&q=");
        path.push_str(&url_encode_query(q));
    }
    http_json(gateway_url, "GET", &path, token, None)
}

pub fn fetch_nodes(
    gateway_url: &str,
    token: Option<&str>,
    limit: usize,
    offset: usize,
    healthy_only: bool,
    query: &str,
) -> Result<PaginatedEnvelope<NodeRecord>, ApiClientError> {
    let mut path = format!("/api/v1/nodes?limit={limit}&offset={offset}&envelope=true");
    if healthy_only {
        path.push_str("&healthy=true");
    }
    let q = query.trim();
    if !q.is_empty() {
        path.push_str("&q=");
        path.push_str(&url_encode_query(q));
    }
    http_json(gateway_url, "GET", &path, token, None)
}

pub fn fetch_overview(
    gateway_url: &str,
    token: Option<&str>,
) -> Result<OverviewRecord, ApiClientError> {
    http_json(gateway_url, "GET", "/api/v1/overview", token, None)
}

pub fn suspend_session(
    gateway_url: &str,
    token: Option<&str>,
    session_id: &str,
) -> Result<(), ApiClientError> {
    let path = format!("/api/v1/sessions/{}/suspend", url_encode_query(session_id));
    http_request(gateway_url, "POST", &path, token, Some("{}"))?;
    Ok(())
}

pub fn kill_session(
    gateway_url: &str,
    token: Option<&str>,
    session_id: &str,
) -> Result<(), ApiClientError> {
    let path = format!("/api/v1/sessions/{}", url_encode_query(session_id));
    http_request(gateway_url, "DELETE", &path, token, None)?;
    Ok(())
}

/// Renames a session on the gateway so every device shows the same name. A blank label restores
/// the default name.
pub fn rename_session(
    gateway_url: &str,
    token: Option<&str>,
    session_id: &str,
    new_label: &str,
) -> Result<(), ApiClientError> {
    let path = format!("/api/v1/sessions/{}", url_encode_query(session_id));
    let body = serde_json::to_string(&RenameBody { label: new_label }).unwrap_or_default();
    http_request(gateway_url, "PATCH", &path, token, Some(&body))?;
    Ok(())
}

pub fn rename_device(
    gateway_url: &str,
    token: Option<&str>,
    device_id: &str,
    new_label: &str,
) -> Result<(), ApiClientError> {
    let path = format!("/api/v1/devices/{}", url_encode_query(device_id));
    let body = serde_json::to_string(&RenameBody { label: new_label }).unwrap_or_default();
    http_request(gateway_url, "PATCH", &path, token, Some(&body))?;
    Ok(())
}

pub fn revoke_device(
    gateway_url: &str,
    token: Option<&str>,
    device_id: &str,
) -> Result<(), ApiClientError> {
    let path = format!("/api/v1/devices/{}", url_encode_query(device_id));
    http_request(gateway_url, "DELETE", &path, token, None)?;
    Ok(())
}

pub fn issue_device_grant(
    gateway_url: &str,
    token: Option<&str>,
    ttl_secs: u64,
) -> Result<DeviceGrantResponse, ApiClientError> {
    let body = serde_json::to_string(&GrantBody { ttl_secs }).unwrap_or_else(|_| "{}".into());
    http_json(
        gateway_url,
        "POST",
        "/api/v1/devices/grant",
        token,
        Some(&body),
    )
}

pub fn poll_device_grant_status(
    gateway_url: &str,
    token: Option<&str>,
    grant_id: &str,
) -> Result<GrantStatusResponse, ApiClientError> {
    let path = format!("/api/v1/devices/grant/{}", url_encode_query(grant_id));
    http_json(gateway_url, "GET", &path, token, None)
}

pub fn revoke_device_grant(
    gateway_url: &str,
    token: Option<&str>,
    grant_id: &str,
) -> Result<(), ApiClientError> {
    let path = format!("/api/v1/devices/grant/{}", url_encode_query(grant_id));
    http_request(gateway_url, "DELETE", &path, token, None)?;
    Ok(())
}

pub fn measure_health_rtt_ms(gateway_url: &str) -> Result<u64, ApiClientError> {
    let started = Instant::now();
    http_request(gateway_url, "GET", "/health", None, None)?;
    Ok(started.elapsed().as_millis().max(1) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_http_chunked_payloads() {
        let raw = b"7\r\n{\"ok\":t\r\n4\r\nrue}\r\n0\r\n\r\n";
        assert_eq!(decode_chunked_body(raw), b"{\"ok\":true}");
    }

    #[test]
    fn session_display_name_prefers_the_synced_custom_label() {
        let json = |extra: &str| -> SessionRecord {
            serde_json::from_str(&format!(
                r#"{{"id":"0123456789abcdef","state":"Running","label":"{extra}","workspace":"proj","agent_label":"Claude Code"{}}}"#,
                if extra == "Build server" { r#","custom_label":true"# } else { "" }
            ))
            .unwrap()
        };
        // Custom names win over the agent/workspace auto name, on every device.
        assert_eq!(json("Build server").display_name(), "Build server");
        // The default `session-xxxx` label is not custom, so the auto name still applies.
        assert_eq!(
            json("session-01234567").display_name(),
            "Claude Code · proj"
        );
    }

    #[test]
    fn encodes_query_values_safely() {
        assert_eq!(url_encode_query("Redmi 14+5G"), "Redmi%2014%2B5G");
    }

    #[test]
    fn chunked_decoder_saturates_huge_sizes_and_parses_ipv6_hosts() {
        let huge = b"ffffffffffffffff\r\nhello";
        assert_eq!(decode_chunked_body(huge), b"hello");

        assert_eq!(
            parse_loopback_host_port("http://[::1]:4040/api").unwrap(),
            ("::1".to_string(), 4040)
        );
        assert_eq!(
            parse_loopback_host_port("http://[::1]").unwrap(),
            ("::1".to_string(), 3030)
        );
        assert_eq!(format_socket_host_port("::1", 3030), "[::1]:3030");
    }
}
