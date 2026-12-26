//! Mobile gateway REST bridge (filled in by the gateway commit).

/// Placeholder gateway client; gains methods in the REST bridge commit.
#[derive(Debug, uniffi::Object)]
pub struct MobileGatewayClient;

/// Result of a successful single-use grant exchange.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PairingResult {
    /// Bearer token. Must be stored exclusively in the platform keystore.
    pub token: String,
}
