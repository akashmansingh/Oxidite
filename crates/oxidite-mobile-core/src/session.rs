//! Session bridge (filled in by the session commit).

/// Placeholder session handle; gains methods in the session commit.
#[derive(Debug, uniffi::Object)]
pub struct MobileSessionHandle;

/// Listener for session events pushed from the Rust session pump.
///
/// Implementations must be `Send + Sync`: callbacks arrive on Tokio worker
/// threads and may be invoked concurrently for different sessions. Keep the
/// implementation non-blocking (post to the UI thread instead).
#[uniffi::export]
pub trait MobileSessionListener: Send + Sync {}
