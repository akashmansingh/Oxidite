//! Bounded async HTTP/1.1 client for Oxidite `/api/v1/*` endpoints.
//!
//! Uses `connect_stream` directly so pinned self-signed TLS and plaintext loopback share the
//! exact same security policy without pulling in an external HTTP client dependency.

use crate::ClientError;
use crate::tls::{TlsPolicy, connect_stream, parse_endpoint_addr};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

/// Default per-request network timeout.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Hard cap on HTTP response body size (16 MiB) so a misbehaving server cannot OOM the client.
pub const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Hard cap on HTTP response header block size (64 KiB).
const MAX_HEADER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Deserialize)]
pub struct ApiErrorDetail {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub status: u16,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApiErrorResponse {
    pub error: ApiErrorDetail,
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
pub struct VersionRecord {
    pub api_version: String,
    #[serde(default)]
    pub server_version: String,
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

#[derive(Debug, Clone, Default, Deserialize)]
pub struct OverviewRecord {
    #[serde(default)]
    pub sessions: OverviewSessions,
    #[serde(default)]
    pub devices: OverviewDevices,
    #[serde(default)]
    pub nodes: OverviewNodes,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SessionRecord {
    pub id: String,
    #[serde(default)]
    pub state: serde_json::Value,
    pub label: Option<String>,
    #[serde(default)]
    pub custom_label: bool,
    pub workspace: Option<String>,
    pub cwd: Option<String>,
    #[serde(default)]
    pub cwd_id: Option<String>,
    #[serde(default)]
    pub home_dir: Option<String>,
    pub active_agent: Option<String>,
    pub agent_label: Option<String>,
    #[serde(default)]
    pub foreground_process: Option<String>,
    pub shell_kind: Option<String>,
    pub owner_node_id: Option<String>,
    pub is_local: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceRecord {
    pub device_id: String,
    pub user_id: String,
    pub label: String,
    pub created_at_secs: u64,
    pub last_seen_at_secs: Option<u64>,
    pub revoked: bool,
    #[serde(default)]
    pub connected: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GrantRecord {
    pub grant_id: String,
    pub grant: String,
    pub expires_in_secs: u64,
    #[serde(default)]
    pub share_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EnrollResponse {
    pub device_id: String,
    #[serde(default)]
    pub user_id: String,
    pub token: String,
    pub label: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NodeRecord {
    pub node_id: String,
    #[serde(default)]
    pub peer_url: String,
    #[serde(default)]
    pub healthy: bool,
    #[serde(default)]
    pub is_self: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ShellRecord {
    pub id: String,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GrantLifecycleState {
    Pending,
    Consumed,
    Expired,
    Revoked,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GrantStatusInfo {
    pub grant_id: String,
    pub status: GrantLifecycleState,
    pub expires_in_secs: u64,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSettingsDto {
    pub theme: String,
    pub sync_with_os: bool,
    pub dim_inactive_panes: bool,
    pub font_family: String,
    pub font_weight: String,
    pub font_size: u16,
    pub line_height: f32,
    pub show_ligatures: bool,
    pub cursor_style: String,
    pub cursor_blink: bool,
    pub gpu_rendering: bool,
    pub tab_width_mode: String,
    pub tab_spacing: u16,
    pub new_tab_position: String,
    pub tab_position: String,
    pub global_hotkey: String,
    pub quake_edge: String,
    pub window_backdrop: bool,
    pub always_show_tabs: bool,
    pub use_active_title: bool,
    pub pane_animations: bool,
    pub trim_paste_whitespace: bool,
    pub auto_copy_selection: bool,
    pub word_delimiters: String,
    pub snap_to_grid: bool,
    pub ctrl_scroll_zoom: bool,
    pub detect_urls: bool,
    pub right_click_paste: bool,
    pub show_project_banner: bool,
}

impl Default for UserSettingsDto {
    fn default() -> Self {
        Self {
            theme: "onyx".to_string(),
            sync_with_os: false,
            dim_inactive_panes: false,
            font_family: "JetBrains Mono".to_string(),
            font_weight: "normal".to_string(),
            font_size: 14,
            line_height: 1.2,
            show_ligatures: false,
            cursor_style: "block".to_string(),
            cursor_blink: true,
            gpu_rendering: true,
            tab_width_mode: "equal".to_string(),
            tab_spacing: 6,
            new_tab_position: "afterLast".to_string(),
            tab_position: "top".to_string(),
            global_hotkey: String::new(),
            quake_edge: "off".to_string(),
            window_backdrop: false,
            always_show_tabs: true,
            use_active_title: true,
            pane_animations: true,
            trim_paste_whitespace: true,
            auto_copy_selection: false,
            word_delimiters: "/\\()\"'-.,:;<>~!@#$%^&*|+=[]{}~?|".to_string(),
            snap_to_grid: true,
            ctrl_scroll_zoom: true,
            detect_urls: true,
            right_click_paste: false,
            show_project_banner: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FsListResponse {
    pub root: String,
    pub entries: Vec<FsEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FsReadResponse {
    pub path: String,
    pub name: String,
    pub content: String,
    pub truncated: bool,
    #[serde(default)]
    pub lossy: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct GithubLabel {
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct GithubAuthor {
    pub login: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GithubItem {
    pub number: u64,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub labels: Vec<GithubLabel>,
    #[serde(default)]
    pub author: Option<GithubAuthor>,
    #[serde(default, alias = "updatedAt")]
    pub updated_at: String,
    #[serde(default)]
    pub body: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GithubOverview {
    pub available: bool,
    pub message: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub repo_url: Option<String>,
    #[serde(default)]
    pub create_pr_url: Option<String>,
    pub pull_request: Option<GithubItem>,
    #[serde(default)]
    pub issues: Vec<GithubItem>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitFileChange {
    pub path: String,
    pub add: u32,
    pub del: u32,
    pub staged: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GitChangesResponse {
    pub is_repo: bool,
    pub folder: Option<String>,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub ahead: u32,
    #[serde(default)]
    pub behind: u32,
    #[serde(default)]
    pub files: Vec<GitFileChange>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitCommitSummary {
    pub hash: String,
    pub subject: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GitBranchesResponse {
    pub is_repo: bool,
    #[serde(default)]
    pub current: String,
    #[serde(default)]
    pub branches: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitOpResponse {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CompletionItem {
    pub value: String,
    pub display: String,
    pub kind: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CompleteResponse {
    pub replace_start: usize,
    pub replace_end: usize,
    pub candidates: Vec<CompletionItem>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateShareResponse {
    pub token: String,
    pub mode: String,
    pub expires_in_secs: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectReport {
    pub wordmark: String,
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub git_branch: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub frameworks: Vec<String>,
    #[serde(default)]
    pub databases: Vec<String>,
    #[serde(default)]
    pub pkg_manager: Option<String>,
    #[serde(default)]
    pub prod_deps: Option<usize>,
    #[serde(default)]
    pub dev_deps: Option<usize>,
    #[serde(default)]
    pub files: usize,
    #[serde(default)]
    pub directories: usize,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub scan_time_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitWorktreeResponse {
    pub path: String,
    pub branch: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AttachmentUploadResponse {
    pub path: String,
    pub filename: String,
    pub size: usize,
    pub mime: String,
}

/// Async REST client targeting one Oxidite gateway endpoint.
#[derive(Debug, Clone)]
pub struct RestClient {
    base_url: Url,
    tls_policy: TlsPolicy,
    token: Option<String>,
    timeout: Duration,
}

impl RestClient {
    /// Builds a REST client for `base_url` (`http://` or `https://`).
    pub fn new(
        base_url: impl AsRef<str>,
        tls_policy: TlsPolicy,
        token: Option<String>,
    ) -> Result<Self, ClientError> {
        let raw = base_url.as_ref().trim_end_matches('/');
        let url = Url::parse(raw).map_err(|e| ClientError::InvalidUrl(e.to_string()))?;
        let (_, _, is_tls) = parse_endpoint_addr(&url)?;
        if matches!(tls_policy, TlsPolicy::PinnedCertSha256(_)) && !is_tls {
            return Err(ClientError::InsecureTransport(format!(
                "scheme '{}' is not encrypted",
                url.scheme()
            )));
        }
        if let Some(ref t) = token
            && (t.contains('\r') || t.contains('\n'))
        {
            return Err(ClientError::InvalidHeader);
        }
        Ok(Self {
            base_url: url,
            tls_policy,
            token,
            timeout: DEFAULT_REQUEST_TIMEOUT,
        })
    }

    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[must_use]
    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    #[must_use]
    pub fn is_loopback(&self) -> bool {
        matches!(
            self.base_url.host_str(),
            Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
        )
    }

    pub fn set_token(&mut self, token: Option<String>) -> Result<(), ClientError> {
        if let Some(ref t) = token
            && (t.contains('\r') || t.contains('\n'))
        {
            return Err(ClientError::InvalidHeader);
        }
        self.token = token;
        Ok(())
    }

    pub async fn health(&self) -> Result<(), ClientError> {
        let (status, body) = self.request_raw("GET", "/health", None, false).await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn version(&self) -> Result<VersionRecord, ClientError> {
        self.get_json("/api/v1/version").await
    }

    pub async fn overview(&self) -> Result<OverviewRecord, ClientError> {
        self.get_json("/api/v1/overview").await
    }

    pub async fn list_sessions(&self) -> Result<Vec<SessionRecord>, ClientError> {
        self.get_json("/api/v1/sessions").await
    }

    pub async fn rename_session(&self, session_id: &str, label: &str) -> Result<(), ClientError> {
        #[derive(Serialize)]
        struct Body<'a> {
            label: &'a str,
        }
        let path = format!("/api/v1/sessions/{}", encode_path_seg(session_id));
        let (status, body) = self
            .request_json("PATCH", &path, Some(&Body { label }), true)
            .await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn delete_session(&self, session_id: &str) -> Result<(), ClientError> {
        let path = format!("/api/v1/sessions/{}", encode_path_seg(session_id));
        let (status, body) = self.request_raw("DELETE", &path, None, true).await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn list_devices(
        &self,
        include_revoked: bool,
    ) -> Result<Vec<DeviceRecord>, ClientError> {
        let path = if include_revoked {
            "/api/v1/devices?revoked=true"
        } else {
            "/api/v1/devices"
        };
        self.get_json(path).await
    }

    pub async fn create_grant(&self) -> Result<GrantRecord, ClientError> {
        self.post_json("/api/v1/devices/grant", &serde_json::json!({}))
            .await
    }

    pub async fn enroll_device(
        &self,
        grant: &str,
        label: &str,
        replace_device_id: Option<&str>,
    ) -> Result<EnrollResponse, ClientError> {
        #[derive(Serialize)]
        struct Body<'a> {
            grant: &'a str,
            label: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            replace_device_id: Option<&'a str>,
        }
        let (status, body) = self
            .request_json(
                "POST",
                "/api/v1/devices/enroll",
                Some(&Body {
                    grant,
                    label,
                    replace_device_id,
                }),
                false,
            )
            .await?;
        if (200..300).contains(&status) {
            serde_json::from_slice(&body).map_err(ClientError::Json)
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn rename_device(&self, device_id: &str, label: &str) -> Result<(), ClientError> {
        #[derive(Serialize)]
        struct Body<'a> {
            label: &'a str,
        }
        let path = format!("/api/v1/devices/{}", encode_path_seg(device_id));
        let (status, body) = self
            .request_json("PATCH", &path, Some(&Body { label }), true)
            .await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn revoke_device(&self, device_id: &str) -> Result<(), ClientError> {
        let path = format!("/api/v1/devices/{}", encode_path_seg(device_id));
        let (status, body) = self.request_raw("DELETE", &path, None, true).await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn list_nodes(&self) -> Result<Vec<NodeRecord>, ClientError> {
        self.get_json("/api/v1/nodes").await
    }

    pub async fn list_shells(&self) -> Result<Vec<ShellRecord>, ClientError> {
        self.get_json("/api/v1/runtime/shells").await
    }

    pub async fn list_shell_profiles(
        &self,
    ) -> Result<Vec<oxidite_proto::ShellProfileInfo>, ClientError> {
        self.get_json("/api/v1/runtime/shell-profiles").await
    }

    pub async fn list_agent_clis(&self) -> Result<Vec<oxidite_proto::AgentCliInfo>, ClientError> {
        self.get_json("/api/v1/runtime/agents").await
    }

    pub async fn admin_shutdown(&self) -> Result<(), ClientError> {
        let (status, body) = self
            .request_raw("POST", "/api/v1/admin/shutdown", None, true)
            .await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn suspend_session(&self, session_id: &str) -> Result<(), ClientError> {
        let path = format!("/api/v1/sessions/{}/suspend", encode_path_seg(session_id));
        let (status, body) = self.request_raw("POST", &path, None, true).await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn create_share(
        &self,
        session_id: &str,
        mode: &str,
        ttl_secs: u64,
    ) -> Result<CreateShareResponse, ClientError> {
        #[derive(Serialize)]
        struct Body<'a> {
            mode: &'a str,
            ttl_secs: u64,
        }
        let path = format!("/api/v1/sessions/{}/share", encode_path_seg(session_id));
        self.post_json(&path, &Body { mode, ttl_secs }).await
    }

    pub async fn revoke_share(&self, share_token: &str) -> Result<(), ClientError> {
        let path = format!("/api/v1/shares/{}", encode_path_seg(share_token));
        let (status, body) = self.request_raw("DELETE", &path, None, true).await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn grant_status(&self, grant_id: &str) -> Result<GrantStatusInfo, ClientError> {
        let path = format!("/api/v1/devices/grant/{}", encode_path_seg(grant_id));
        self.get_json(&path).await
    }

    pub async fn revoke_grant(&self, grant_id: &str) -> Result<(), ClientError> {
        let path = format!("/api/v1/devices/grant/{}", encode_path_seg(grant_id));
        let (status, body) = self.request_raw("DELETE", &path, None, true).await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn get_settings(&self) -> Result<UserSettingsDto, ClientError> {
        self.get_json("/api/v1/settings").await
    }

    pub async fn put_settings(
        &self,
        settings: &UserSettingsDto,
    ) -> Result<UserSettingsDto, ClientError> {
        let (status, body) = self
            .request_json("PUT", "/api/v1/settings", Some(settings), true)
            .await?;
        if (200..300).contains(&status) {
            serde_json::from_slice(&body).map_err(ClientError::Json)
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn complete(
        &self,
        session_id: &str,
        line: &str,
        cursor: usize,
    ) -> Result<CompleteResponse, ClientError> {
        let path = format!(
            "/api/v1/complete?session={}&line={}&cursor={cursor}",
            encode_path_seg(session_id),
            encode_path_seg(line),
        );
        self.get_json(&path).await
    }

    pub async fn fs_list(
        &self,
        session_id: &str,
        dir: Option<&str>,
    ) -> Result<FsListResponse, ClientError> {
        let mut path = format!("/api/v1/fs/list?session={}", encode_path_seg(session_id));
        if let Some(d) = dir {
            path.push_str("&path=");
            path.push_str(&encode_path_seg(d));
        }
        self.get_json(&path).await
    }

    pub async fn fs_read(
        &self,
        session_id: &str,
        file_path: &str,
    ) -> Result<FsReadResponse, ClientError> {
        let path = format!(
            "/api/v1/fs/read?session={}&path={}",
            encode_path_seg(session_id),
            encode_path_seg(file_path),
        );
        self.get_json(&path).await
    }

    pub async fn fs_read_bytes(
        &self,
        session_id: &str,
        file_path: &str,
    ) -> Result<Vec<u8>, ClientError> {
        let path = format!(
            "/api/v1/fs/raw?session={}&path={}",
            encode_path_seg(session_id),
            encode_path_seg(file_path),
        );
        let (status, body) = self.request_raw("GET", &path, None, true).await?;
        if (200..300).contains(&status) {
            Ok(body)
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    /// Saves a file. `expected` is the content the edit started from; `None` creates a file.
    pub async fn fs_write(
        &self,
        session_id: &str,
        file_path: &str,
        content: &str,
        expected: Option<&str>,
    ) -> Result<(), ClientError> {
        #[derive(Serialize)]
        struct Body<'a> {
            session: &'a str,
            path: &'a str,
            content: &'a str,
            expected: Option<&'a str>,
        }
        let body = Body {
            session: session_id,
            path: file_path,
            content,
            expected,
        };
        let (status, response) = self
            .request_json("POST", "/api/v1/fs/write", Some(&body), true)
            .await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(parse_api_error(status, &response))
        }
    }

    pub async fn github_overview(&self, session_id: &str) -> Result<GithubOverview, ClientError> {
        self.get_json(&format!(
            "/api/v1/github/overview?session={}",
            encode_path_seg(session_id)
        ))
        .await
    }

    pub async fn github_create_pr(
        &self,
        session_id: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<GitOpResponse, ClientError> {
        #[derive(Serialize)]
        struct Body<'a> {
            session: &'a str,
            title: &'a str,
            body: &'a str,
            draft: bool,
        }
        self.post_json(
            "/api/v1/github/pr",
            &Body {
                session: session_id,
                title,
                body,
                draft,
            },
        )
        .await
    }

    pub async fn git_changes(&self, session_id: &str) -> Result<GitChangesResponse, ClientError> {
        let path = format!(
            "/api/v1/git/changes?session={}",
            encode_path_seg(session_id)
        );
        self.get_json(&path).await
    }

    pub async fn git_diff(&self, session_id: &str, file_path: &str) -> Result<String, ClientError> {
        let path = format!(
            "/api/v1/git/diff?session={}&path={}",
            encode_path_seg(session_id),
            encode_path_seg(file_path),
        );
        let (status, body) = self.request_raw("GET", &path, None, true).await?;
        if (200..300).contains(&status) {
            Ok(String::from_utf8_lossy(&body).into_owned())
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn git_log(&self, session_id: &str) -> Result<Vec<GitCommitSummary>, ClientError> {
        let path = format!("/api/v1/git/log?session={}", encode_path_seg(session_id));
        self.get_json(&path).await
    }

    pub async fn git_branches(&self, session_id: &str) -> Result<GitBranchesResponse, ClientError> {
        let path = format!(
            "/api/v1/git/branches?session={}",
            encode_path_seg(session_id)
        );
        self.get_json(&path).await
    }

    pub async fn git_stage(
        &self,
        session_id: &str,
        paths: &[String],
        staged: bool,
    ) -> Result<(), ClientError> {
        #[derive(Serialize)]
        struct Body<'a> {
            session: &'a str,
            paths: &'a [String],
            staged: bool,
        }
        let (status, body) = self
            .request_json(
                "POST",
                "/api/v1/git/stage",
                Some(&Body {
                    session: session_id,
                    paths,
                    staged,
                }),
                true,
            )
            .await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn git_commit(
        &self,
        session_id: &str,
        message: &str,
        mode: &str,
    ) -> Result<(), ClientError> {
        #[derive(Serialize)]
        struct Body<'a> {
            session: &'a str,
            message: &'a str,
            mode: &'a str,
        }
        let (status, body) = self
            .request_json(
                "POST",
                "/api/v1/git/commit",
                Some(&Body {
                    session: session_id,
                    message,
                    mode,
                }),
                true,
            )
            .await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn git_checkout(&self, session_id: &str, branch: &str) -> Result<(), ClientError> {
        #[derive(Serialize)]
        struct Body<'a> {
            session: &'a str,
            branch: &'a str,
        }
        let (status, body) = self
            .request_json(
                "POST",
                "/api/v1/git/checkout",
                Some(&Body {
                    session: session_id,
                    branch,
                }),
                true,
            )
            .await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn git_fetch(&self, session_id: &str) -> Result<(), ClientError> {
        #[derive(Serialize)]
        struct Body<'a> {
            session: &'a str,
        }
        let (status, body) = self
            .request_json(
                "POST",
                "/api/v1/git/fetch",
                Some(&Body {
                    session: session_id,
                }),
                true,
            )
            .await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn git_pull(&self, session_id: &str) -> Result<GitOpResponse, ClientError> {
        #[derive(Serialize)]
        struct Body<'a> {
            session: &'a str,
        }
        self.post_json(
            "/api/v1/git/pull",
            &Body {
                session: session_id,
            },
        )
        .await
    }

    pub async fn git_push(&self, session_id: &str) -> Result<GitOpResponse, ClientError> {
        #[derive(Serialize)]
        struct Body<'a> {
            session: &'a str,
        }
        self.post_json(
            "/api/v1/git/push",
            &Body {
                session: session_id,
            },
        )
        .await
    }

    pub async fn git_worktree(
        &self,
        session_id: &str,
        branch: &str,
    ) -> Result<GitWorktreeResponse, ClientError> {
        #[derive(Serialize)]
        struct Body<'a> {
            session: &'a str,
            branch: &'a str,
        }
        self.post_json(
            "/api/v1/git/worktree",
            &Body {
                session: session_id,
                branch,
            },
        )
        .await
    }

    pub async fn project_scan(&self, session_id: &str) -> Result<ProjectReport, ClientError> {
        let path = format!(
            "/api/v1/project/scan?session={}",
            encode_path_seg(session_id)
        );
        self.get_json(&path).await
    }

    pub async fn upload_attachment(
        &self,
        session_id: &str,
        filename: &str,
        bytes: &[u8],
    ) -> Result<AttachmentUploadResponse, ClientError> {
        const MAX_ATTACHMENT_BYTES: usize = 25 * 1024 * 1024;
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err(ClientError::ResponseTooLarge {
                limit: MAX_ATTACHMENT_BYTES,
            });
        }
        let encoded_name = encode_path_seg(filename);
        let path = format!(
            "/api/v1/sessions/{}/attachments",
            encode_path_seg(session_id)
        );
        let headers = [
            ("Content-Type", "application/octet-stream"),
            ("X-Filename", encoded_name.as_str()),
        ];
        let (status, body) = self
            .request_raw_with_headers(
                "POST",
                &path,
                Some(bytes),
                true,
                &headers,
                self.timeout.max(Duration::from_secs(60)),
            )
            .await?;
        if (200..300).contains(&status) {
            serde_json::from_slice(&body).map_err(ClientError::Json)
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        let (status, body) = self.request_raw("GET", path, None, true).await?;
        if (200..300).contains(&status) {
            serde_json::from_slice(&body).map_err(ClientError::Json)
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    pub async fn post_json<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        payload: &B,
    ) -> Result<T, ClientError> {
        let (status, body) = self.request_json("POST", path, Some(payload), true).await?;
        if (200..300).contains(&status) {
            serde_json::from_slice(&body).map_err(ClientError::Json)
        } else {
            Err(parse_api_error(status, &body))
        }
    }

    async fn request_json<B: Serialize>(
        &self,
        method: &str,
        path: &str,
        payload: Option<&B>,
        send_auth: bool,
    ) -> Result<(u16, Vec<u8>), ClientError> {
        let encoded = match payload {
            Some(p) => Some(serde_json::to_vec(p)?),
            None => None,
        };
        self.request_raw(method, path, encoded.as_deref(), send_auth)
            .await
    }

    async fn request_raw(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        send_auth: bool,
    ) -> Result<(u16, Vec<u8>), ClientError> {
        let extra = if body.is_some() {
            [("Content-Type", "application/json")]
        } else {
            [("", "")]
        };
        let slice = if body.is_some() { &extra[..] } else { &[] };
        self.request_raw_with_headers(method, path, body, send_auth, slice, self.timeout)
            .await
    }

    async fn request_raw_with_headers(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        send_auth: bool,
        extra_headers: &[(&str, &str)],
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), ClientError> {
        if path.contains('\r') || path.contains('\n') || !path.starts_with('/') {
            return Err(ClientError::InvalidHeader);
        }
        let (host, port, is_tls) = parse_endpoint_addr(&self.base_url)?;
        let default_port = if is_tls { 443 } else { 80 };
        let host_header = if port == default_port {
            host
        } else {
            format!("{host}:{port}")
        };

        let mut req = String::with_capacity(256);
        req.push_str(method);
        req.push(' ');
        req.push_str(path);
        req.push_str(" HTTP/1.1\r\nHost: ");
        req.push_str(&host_header);
        req.push_str("\r\nConnection: close\r\nAccept: application/json\r\n");
        if send_auth && let Some(ref token) = self.token {
            req.push_str("Authorization: Bearer ");
            req.push_str(token);
            req.push_str("\r\n");
        }
        for &(k, v) in extra_headers {
            if k.is_empty() {
                continue;
            }
            if k.contains('\r') || k.contains('\n') || v.contains('\r') || v.contains('\n') {
                return Err(ClientError::InvalidHeader);
            }
            req.push_str(k);
            req.push_str(": ");
            req.push_str(v);
            req.push_str("\r\n");
        }
        if let Some(payload) = body {
            req.push_str("Content-Length: ");
            req.push_str(&payload.len().to_string());
            req.push_str("\r\n");
        }
        req.push_str("\r\n");

        let fut = async {
            let mut stream = connect_stream(&self.base_url, &self.tls_policy, timeout).await?;
            stream.write_all(req.as_bytes()).await?;
            if let Some(payload) = body {
                stream.write_all(payload).await?;
            }
            stream.flush().await?;
            read_http_response(&mut stream).await
        };

        tokio::time::timeout(timeout, fut)
            .await
            .map_err(|_| ClientError::Timeout)?
    }
}

fn parse_api_error(status: u16, body: &[u8]) -> ClientError {
    if let Ok(parsed) = serde_json::from_slice::<ApiErrorResponse>(body) {
        return ClientError::Api {
            status,
            code: parsed.error.code,
            message: parsed.error.message,
        };
    }
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    let message = if trimmed.is_empty() {
        format!("HTTP {status}")
    } else {
        trimmed.chars().take(240).collect()
    };
    ClientError::Api {
        status,
        code: format!("HTTP_{status}"),
        message,
    }
}

fn encode_path_seg(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{b:02X}"));
        }
    }
    out
}

async fn read_http_response<S: tokio::io::AsyncRead + Unpin>(
    stream: &mut S,
) -> Result<(u16, Vec<u8>), ClientError> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 8192];
    let header_end = loop {
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(ClientError::Http("response headers exceeded 64 KiB".into()));
        }
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Err(ClientError::Http("connection closed before headers".into()));
        }
        buf.extend_from_slice(&tmp[..n]);
    };

    let header_bytes = &buf[..header_end];
    let header_text = std::str::from_utf8(header_bytes)
        .map_err(|_| ClientError::Http("non-UTF-8 response headers".into()))?;
    let mut lines = header_text.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| ClientError::Http("missing HTTP status line".into()))?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| ClientError::Http("malformed HTTP status line".into()))?;

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("content-length") {
                content_length = val.parse::<usize>().ok();
            } else if key.eq_ignore_ascii_case("transfer-encoding")
                && val.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }

    let mut body = buf[header_end + 4..].to_vec();
    if let Some(expected) = content_length {
        if expected > MAX_RESPONSE_BYTES {
            return Err(ClientError::ResponseTooLarge {
                limit: MAX_RESPONSE_BYTES,
            });
        }
        while body.len() < expected {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Err(ClientError::Http("truncated HTTP response body".into()));
            }
            let remaining = expected - body.len();
            body.extend_from_slice(&tmp[..n.min(remaining)]);
        }
        body.truncate(expected);
        Ok((status, body))
    } else if chunked {
        while !has_chunked_terminator(&body) {
            if body.len() > MAX_RESPONSE_BYTES.saturating_add(65536) {
                return Err(ClientError::ResponseTooLarge {
                    limit: MAX_RESPONSE_BYTES,
                });
            }
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&tmp[..n]);
        }
        let decoded = decode_chunked(&body)?;
        Ok((status, decoded))
    } else {
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            if body.len().saturating_add(n) > MAX_RESPONSE_BYTES {
                return Err(ClientError::ResponseTooLarge {
                    limit: MAX_RESPONSE_BYTES,
                });
            }
            body.extend_from_slice(&tmp[..n]);
        }
        Ok((status, body))
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Checks chunk boundaries structurally so `\r\n0\r\n` inside a chunk payload never terminates early.
fn has_chunked_terminator(buf: &[u8]) -> bool {
    let mut pos = 0usize;
    while pos < buf.len() {
        let Some(rel_crlf) = buf[pos..].windows(2).position(|w| w == b"\r\n") else {
            return false;
        };
        let Ok(size_line) = std::str::from_utf8(&buf[pos..pos + rel_crlf]) else {
            return false;
        };
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            return false;
        };
        pos += rel_crlf + 2;
        if size == 0 {
            return buf[pos..].starts_with(b"\r\n")
                || buf[pos..].windows(4).any(|w| w == b"\r\n\r\n");
        }
        let Some(end) = pos.checked_add(size) else {
            return false;
        };
        if end + 2 > buf.len() {
            return false;
        }
        pos = end + 2;
    }
    false
}

pub(crate) fn decode_chunked(input: &[u8]) -> Result<Vec<u8>, ClientError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let rel_crlf = input[pos..]
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| ClientError::Http("malformed chunked encoding".into()))?;
        let size_line = std::str::from_utf8(&input[pos..pos + rel_crlf])
            .map_err(|_| ClientError::Http("non-UTF-8 chunk size".into()))?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| ClientError::Http("invalid chunk size".into()))?;
        pos += rel_crlf + 2;
        if size == 0 {
            break;
        }
        if out.len().saturating_add(size) > MAX_RESPONSE_BYTES {
            return Err(ClientError::ResponseTooLarge {
                limit: MAX_RESPONSE_BYTES,
            });
        }
        let end = pos
            .checked_add(size)
            .filter(|e| *e <= input.len())
            .ok_or_else(|| ClientError::Http("truncated chunk payload".into()))?;
        out.extend_from_slice(&input[pos..end]);
        pos = end;
        if input[pos..].starts_with(b"\r\n") {
            pos += 2;
        } else {
            return Err(ClientError::Http("missing CRLF after chunk".into()));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_chunked_payload_and_rejects_truncation() {
        let raw = b"5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(raw).unwrap(), b"hello world");
        assert!(decode_chunked(b"a\r\nshort\r\n0\r\n\r\n").is_err());
        assert!(decode_chunked(b"ffffffffffffffff\r\n\r\n").is_err());
    }

    #[test]
    fn chunked_terminator_ignores_marker_inside_payload() {
        let payload = b"abc\r\n0\r\n\r\ndef";
        let frame_partial = format!("{:x}\r\n", payload.len()).into_bytes();
        let mut partial = frame_partial.clone();
        partial.extend_from_slice(&payload[..8]);
        assert!(!has_chunked_terminator(&partial));

        let mut complete = frame_partial;
        complete.extend_from_slice(payload);
        complete.extend_from_slice(b"\r\n0\r\n\r\n");
        assert!(has_chunked_terminator(&complete));
        assert_eq!(decode_chunked(&complete).unwrap(), payload);
    }

    #[test]
    fn rejects_plaintext_when_tls_pinned() {
        let err = RestClient::new(
            "http://192.168.1.5:8443",
            TlsPolicy::PinnedCertSha256([0x11; 32]),
            None,
        );
        assert!(matches!(err, Err(ClientError::InsecureTransport(_))));
    }
}
