//! UniFFI bridge exposing the Oxidite Rust client core and VT engine to the
//! Kotlin/Swift mobile clients.
//!
//! Design rules for this crate (see `AGENTS.md` and the native mobile app plan):
//!
//! - Kotlin/Swift never re-implements MessagePack framing, VT parsing, TLS pinning,
//!   flow-control acks, or reconnect backoff. All of it lives in `oxidite-client` and
//!   `oxidite-vt` behind this bridge.
//! - FFI entry points are synchronous from the foreign language's point of view.
//!   Async REST work runs on a dedicated plain OS worker thread (see [`BridgeRuntime`])
//!   so that a foreign-language listener callback can safely call back into the bridge
//!   without deadlocking or panicking inside a Tokio worker.
//! - Error messages crossing FFI never contain bearer tokens, passwords, keystrokes,
//!   or terminal output.
//! - The session event pump is the sole owner of each session's `Terminal`; FFI methods
//!   only enqueue commands.

mod direct;
mod gateway;
mod grid;
mod session;
mod types;

pub use gateway::{MobileGatewayClient, PairingResult};
pub use session::{MobileSessionHandle, MobileSessionListener};
pub use types::*;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use oxidite_client::ClientError;

/// Upper bound on how long an FFI call waits for the bridge worker before failing.
///
/// Individual REST requests carry their own (shorter) timeouts; this is the
/// last-resort guard against a wedged worker thread.
const FFI_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Errors returned across the FFI boundary.
///
/// Variants carry human-readable messages only. Client-side messages are documented
/// never to embed tokens, passwords, keystrokes, or session output.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum MobileError {
    #[error("invalid pairing payload: {0}")]
    InvalidPayload(String),
    #[error("TLS certificate pin is required for an encrypted endpoint")]
    MissingCertPin,
    #[error("no reachable endpoint ({attempts} tried)")]
    NoReachableEndpoint { attempts: u32 },
    #[error("request timed out")]
    Timeout,
    #[error("bridge is closed")]
    Closed,
    #[error("api error: {0}")]
    Api(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("internal error: {0}")]
    Internal(String),
}

impl From<ClientError> for MobileError {
    fn from(err: ClientError) -> Self {
        match err {
            // `ClientError` messages are documented to never carry secrets.
            ClientError::Api {
                status,
                code,
                message,
            } => Self::Api(format!("{status} {code}: {message}")),
            ClientError::Timeout => Self::Timeout,
            ClientError::NoReachableEndpoint { attempts } => Self::NoReachableEndpoint {
                attempts: attempts as u32,
            },
            other => Self::Api(other.to_string()),
        }
    }
}

type Job = Box<dyn FnOnce(&tokio::runtime::Handle) + Send>;

/// Owns the Tokio runtime used by every bridge object plus a dedicated plain OS
/// worker thread that executes blocking FFI requests.
///
/// Why the extra thread: `Handle::block_on` must never run on a Tokio worker
/// thread (it panics inside an async context). Foreign-language listener
/// callbacks are invoked from the session pump task, i.e. from a Tokio worker;
/// if such a callback called `block_on` directly it would panic. Routing every
/// blocking request through the plain worker thread makes re-entrant calls from
/// callbacks safe: the Tokio worker merely waits on a channel while the plain
/// worker executes the request.
pub(crate) struct BridgeRuntime {
    handle: tokio::runtime::Handle,
    jobs: std::sync::mpsc::Sender<Job>,
}

impl BridgeRuntime {
    /// Builds the runtime and starts the bridge worker thread.
    pub(crate) fn new() -> Result<Arc<Self>, MobileError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("oxidite-mobile")
            .enable_all()
            .build()
            .map_err(|e| MobileError::Internal(format!("build runtime: {e}")))?;
        let handle = runtime.handle().clone();
        let worker_handle = handle.clone();
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        // The worker thread owns the runtime: it shuts down (and aborts remaining
        // tasks) once every `BridgeRuntime` handle is dropped and the channel closes.
        std::thread::Builder::new()
            .name("oxidite-ffi".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job(&worker_handle);
                }
                drop(runtime);
            })
            .map_err(|e| MobileError::Internal(format!("spawn bridge worker: {e}")))?;
        Ok(Arc::new(Self { handle, jobs: tx }))
    }

    /// Runs `fut` on the runtime and blocks the calling (foreign) thread until
    /// it completes. Must not be called from the bridge worker thread itself.
    pub(crate) fn run<T: Send + 'static>(
        &self,
        fut: impl Future<Output = T> + Send + 'static,
    ) -> Result<T, MobileError> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<T>(1);
        let job: Job = Box::new(move |handle| {
            let value = handle.block_on(fut);
            let _ = tx.send(value);
        });
        self.jobs.send(job).map_err(|_| MobileError::Closed)?;
        match rx.recv_timeout(FFI_REQUEST_TIMEOUT) {
            Ok(value) => Ok(value),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(MobileError::Timeout),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Err(MobileError::Internal("bridge worker terminated".into()))
            }
        }
    }

    /// Spawns a long-lived task (e.g. the session event pump) on the runtime.
    pub(crate) fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        self.handle.spawn(task);
    }
}

uniffi::setup_scaffolding!();
