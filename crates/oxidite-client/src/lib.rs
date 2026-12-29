//! Shared Rust client core for Oxidite desktop and mobile applications.
//!
//! Provides:
//! - [`tls`]: pinned self-signed TLS (SHA-256 certificate digest checked in constant time)
//! - [`endpoint`]: multi-transport endpoint profiles (USB, LAN/mDNS, Tailscale) and racing
//! - [`rest`]: bounded async HTTP/1.1 client for `/api/v1/*`
//! - [`session`]: resumable WebSocket session client mirroring the wire protocol invariants

pub mod endpoint;
pub mod rest;
pub mod session;
pub mod tls;

use thiserror::Error;

pub use endpoint::{EndpointCandidate, EndpointProfile, SelectedEndpoint, TransportKind};
pub use oxidite_proto::{AgentCliInfo, ShellProfileInfo};
pub use rest::{
    ApiErrorResponse, AttachmentUploadResponse, CompleteResponse, CompletionItem,
    CreateShareResponse, DeviceRecord, FsEntry, FsListResponse, FsReadResponse,
    GitBranchesResponse, GitChangesResponse, GitCommitSummary, GitFileChange, GitOpResponse,
    GitWorktreeResponse, GrantLifecycleState, GrantRecord, GrantStatusInfo, NodeRecord,
    OverviewRecord, PaginatedEnvelope, ProjectReport, RestClient, SessionRecord, ShellRecord,
    UserSettingsDto, VersionRecord,
};
pub use session::{
    LinkState, SessionClientConfig, SessionClientHandle, SessionEvent, SessionTarget,
};
pub use tls::{TlsPolicy, compute_cert_sha256, format_cert_pin, parse_sha256_pin};

/// Errors returned by `oxidite-client` operations.
///
/// Messages must never contain bearer tokens, passwords, keystrokes, or raw terminal output.
#[derive(Debug, Error)]
pub enum ClientError {
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("invalid TLS certificate pin: {0}")]
    InvalidPin(String),
    #[error("refusing insecure transport for pinned endpoint: {0}")]
    InsecureTransport(String),
    #[error("invalid HTTP header value")]
    InvalidHeader,
    #[error("connection timed out")]
    Timeout,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TLS error: {0}")]
    Tls(String),
    #[error("HTTP protocol error: {0}")]
    Http(String),
    #[error("response body exceeded limit of {limit} bytes")]
    ResponseTooLarge { limit: usize },
    #[error("API error ({status} {code}): {message}")]
    Api {
        status: u16,
        code: String,
        message: String,
    },
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("WebSocket error: {0}")]
    WebSocket(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("no reachable endpoint found ({attempts} tried)")]
    NoReachableEndpoint { attempts: usize },
    #[error("session client command channel closed")]
    Closed,
}
