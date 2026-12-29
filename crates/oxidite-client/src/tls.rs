//! TLS helpers supporting SHA-256 certificate pinning for zero-relay direct connect.
//!
//! Direct USB/Wi-Fi gateways generate a self-signed certificate and publish its SHA-256 digest
//! in the one-time pairing QR payload. [`PinnedCertVerifier`] verifies both the constant-time
//! SHA-256 digest match and the TLS 1.2/1.3 handshake signature using `ring`.

use crate::ClientError;
use rustls::{
    ClientConfig, DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature},
};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use sha2::{Digest, Sha256};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::{TlsConnector, client::TlsStream};
use url::Url;

/// TLS verification policy for an endpoint connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TlsPolicy {
    /// Plaintext HTTP/WS (only permitted for loopback or explicit test usage).
    Plain,
    /// HTTPS/WSS pinned to an exact leaf certificate SHA-256 digest.
    PinnedCertSha256([u8; 32]),
}

/// Computes the SHA-256 digest of a DER-encoded X.509 certificate.
#[must_use]
pub fn compute_cert_sha256(cert_der: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(cert_der);
    let out = hasher.finalize();
    let mut digest = [0u8; 32];
    digest.copy_from_slice(&out);
    digest
}

/// Formats a SHA-256 certificate digest as `sha256:<lowercase hex>`.
#[must_use]
pub fn format_cert_pin(digest: &[u8; 32]) -> String {
    format!("sha256:{}", hex::encode(digest))
}

/// Parses a SHA-256 certificate pin (`sha256:<64-hex>`, bare `<64-hex>`, or colon-separated).
pub fn parse_sha256_pin(input: &str) -> Result<[u8; 32], ClientError> {
    let trimmed = input.trim();
    let without_prefix = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .unwrap_or(trimmed);
    let cleaned: String = without_prefix
        .chars()
        .filter(|c| *c != ':' && *c != ' ')
        .collect();
    if cleaned.len() != 64 || !cleaned.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ClientError::InvalidPin(
            "expected 64 hex characters (optionally prefixed with sha256:)".into(),
        ));
    }
    let bytes = hex::decode(cleaned)
        .map_err(|_| ClientError::InvalidPin("invalid hexadecimal encoding".into()))?;
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Ok(out)
}

fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

#[derive(Debug)]
struct PinnedCertVerifier {
    expected_sha256: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let actual = compute_cert_sha256(end_entity.as_ref());
        if ct_eq_32(&actual, &self.expected_sha256) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "pinned TLS certificate SHA-256 mismatch".into(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Builds a `rustls::ClientConfig` pinned to a single leaf certificate SHA-256 digest.
pub fn build_pinned_client_config(expected_sha256: [u8; 32]) -> Arc<ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(PinnedCertVerifier {
        expected_sha256,
        provider: Arc::clone(&provider),
    });
    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("ring provider supports TLS 1.2 and 1.3")
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Arc::new(cfg)
}

/// Unified stream wrapper over plaintext TCP or TLS.
pub enum ClientStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for ClientStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for ClientStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

/// Extracts `(host, port, is_tls)` from an `http`/`https`/`ws`/`wss` URL.
pub fn parse_endpoint_addr(url: &Url) -> Result<(String, u16, bool), ClientError> {
    let is_tls = match url.scheme() {
        "https" | "wss" => true,
        "http" | "ws" => false,
        other => {
            return Err(ClientError::InvalidUrl(format!(
                "unsupported scheme '{other}'"
            )));
        }
    };
    let host = url
        .host_str()
        .ok_or_else(|| ClientError::InvalidUrl("missing host".into()))?
        .to_string();
    let default_port = if is_tls { 443 } else { 80 };
    let port = url.port().unwrap_or(default_port);
    Ok((host, port, is_tls))
}

/// Opens a TCP or pinned-TLS stream to `url` within `timeout`.
///
/// Refuses plaintext schemes (`http://`, `ws://`) when `tls_policy` is pinned.
pub async fn connect_stream(
    url: &Url,
    tls_policy: &TlsPolicy,
    timeout: Duration,
) -> Result<ClientStream, ClientError> {
    let (host, port, is_tls) = parse_endpoint_addr(url)?;
    if matches!(tls_policy, TlsPolicy::PinnedCertSha256(_)) && !is_tls {
        return Err(ClientError::InsecureTransport(format!(
            "scheme '{}' is not encrypted",
            url.scheme()
        )));
    }
    let clean_host = host.trim_start_matches('[').trim_end_matches(']');
    let addr = format!("{host}:{port}");
    let tcp = tokio::time::timeout(timeout, TcpStream::connect(&addr))
        .await
        .map_err(|_| ClientError::Timeout)?
        .map_err(ClientError::Io)?;
    let _ = tcp.set_nodelay(true);

    match (is_tls, tls_policy) {
        (false, TlsPolicy::Plain) => Ok(ClientStream::Plain(tcp)),
        (true, TlsPolicy::PinnedCertSha256(pin)) => {
            let server_name = ServerName::try_from(clean_host.to_string())
                .map_err(|_| ClientError::InvalidUrl(format!("invalid TLS host '{clean_host}'")))?;
            let connector = TlsConnector::from(build_pinned_client_config(*pin));
            let tls_stream = tokio::time::timeout(timeout, connector.connect(server_name, tcp))
                .await
                .map_err(|_| ClientError::Timeout)?
                .map_err(|e| ClientError::Tls(e.to_string()))?;
            Ok(ClientStream::Tls(Box::new(tls_stream)))
        }
        (true, TlsPolicy::Plain) => Err(ClientError::Tls(
            "TLS endpoint requires a pinned certificate digest (system roots not yet configured)"
                .into(),
        )),
        (false, TlsPolicy::PinnedCertSha256(_)) => unreachable!("checked above"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_sha256_pin() {
        let raw = [0xab_u8; 32];
        let formatted = format_cert_pin(&raw);
        assert!(formatted.starts_with("sha256:"));
        assert_eq!(parse_sha256_pin(&formatted).unwrap(), raw);

        let bare = hex::encode(raw);
        assert_eq!(parse_sha256_pin(&bare).unwrap(), raw);
        assert!(parse_sha256_pin("sha256:not-hex").is_err());
        assert!(parse_sha256_pin("abcd").is_err());
    }
}
