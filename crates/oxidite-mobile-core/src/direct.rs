//! Pairing payload parsing and endpoint racing for zero-relay direct connect.
//!
//! Two payload shapes are accepted:
//!
//! 1. **Multi-endpoint payload** (the format for the desktop's
//!    `Settings -> Devices & Pairing` QR):
//!    `oxidite-pair://v1?d=<base64url(UTF-8 JSON)>` where the JSON is:
//!
//!    ```json
//!    {
//!      "grant": "eg_...",
//!      "gateway_id": "gw-...",
//!      "endpoints": [{ "kind": "UsbAdb", "base_url": "https://127.0.0.1:8443" }],
//!      "cert_sha256": "<64 hex chars>"
//!    }
//!    ```
//!
//!    `endpoints` are listed in preference order (the race still re-sorts by
//!    transport priority), and `cert_sha256` pins the gateway's self-signed
//!    certificate. It is mandatory whenever any endpoint is `https`.
//!
//! 2. **Legacy single-endpoint payload**: any URL carrying `#pair=<grant>`
//!    (today's desktop QR, e.g. `http://192.168.1.10:8787/#pair=eg_...`).
//!    The transport is inferred from the URL host. Because the legacy payload
//!    carries no certificate pin, `https` URLs are rejected with
//!    [`MobileError::MissingCertPin`] instead of being trusted blindly.

use std::time::Duration;

use base64::Engine as _;
use oxidite_client::{
    EndpointCandidate, EndpointProfile, SelectedEndpoint, TlsPolicy, TransportKind,
    endpoint::race_endpoints, parse_sha256_pin,
};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::MobileError;

/// Default per-endpoint probe timeout while racing transport candidates.
pub(crate) const RACE_TIMEOUT: Duration = Duration::from_secs(3);

/// A parsed pairing payload: the single-use grant plus the endpoint profile
/// it unlocks.
#[derive(Debug, Clone)]
pub(crate) struct PairingPlan {
    pub grant: String,
    pub profile: EndpointProfile,
}

/// Wire shape of the `oxidite-pair://v1` payload (JSON before base64url).
#[derive(Debug, Deserialize)]
struct PairPayloadV1 {
    grant: String,
    #[serde(default)]
    gateway_id: Option<String>,
    endpoints: Vec<EndpointCandidate>,
    #[serde(default)]
    cert_sha256: Option<String>,
}

/// Persisted, non-secret pairing state stored by the mobile app so a paired
/// gateway can be restored after an app restart without re-scanning the QR.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct PairedProfile {
    gateway_id: String,
    candidates: Vec<EndpointCandidate>,
    #[serde(default)]
    cert_sha256: Option<String>,
}

/// Parses either supported pairing payload into a [`PairingPlan`].
pub(crate) fn parse_pairing_payload(payload: &str) -> Result<PairingPlan, MobileError> {
    let payload = payload.trim();
    if let Some(rest) = payload.strip_prefix("oxidite-pair://") {
        return parse_v1_payload(rest);
    }
    if payload.contains("#pair=") {
        return parse_legacy_payload(payload);
    }
    Err(MobileError::InvalidPayload(
        "unrecognized payload (expected oxidite-pair://v1 or ...#pair=<grant>)".into(),
    ))
}

/// Parses the `v1?d=<base64url>` multi-endpoint payload.
fn parse_v1_payload(rest: &str) -> Result<PairingPlan, MobileError> {
    let query = rest
        .strip_prefix("v1?")
        .ok_or_else(|| MobileError::InvalidPayload("unsupported version".into()))?;
    let encoded = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("d="))
        .ok_or_else(|| MobileError::InvalidPayload("missing d= parameter".into()))?;
    let json = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| MobileError::InvalidPayload("d= is not base64url".into()))?;
    let parsed: PairPayloadV1 = serde_json::from_slice(&json)
        .map_err(|e| MobileError::InvalidPayload(format!("bad JSON: {e}")))?;

    if parsed.grant.trim().is_empty() {
        return Err(MobileError::InvalidPayload("empty grant".into()));
    }
    if parsed.endpoints.is_empty() {
        return Err(MobileError::InvalidPayload("no endpoints".into()));
    }
    for candidate in &parsed.endpoints {
        validate_candidate(candidate)?;
    }

    let tls_policy = policy_from_pin(parsed.cert_sha256.as_deref(), &parsed.endpoints)?;
    let gateway_id = parsed
        .gateway_id
        .filter(|g| !g.trim().is_empty())
        .unwrap_or_else(|| {
            Url::parse(&parsed.endpoints[0].base_url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_default()
        });

    Ok(PairingPlan {
        grant: parsed.grant,
        profile: EndpointProfile {
            gateway_id,
            candidates: parsed.endpoints,
            tls_policy,
        },
    })
}

/// Parses the legacy `<base-url>/#pair=<grant>` payload. The legacy QR has no
/// certificate pin, so only plain `http` endpoints are usable.
fn parse_legacy_payload(payload: &str) -> Result<PairingPlan, MobileError> {
    let url =
        Url::parse(payload).map_err(|e| MobileError::InvalidPayload(format!("bad URL: {e}")))?;
    let fragment = url
        .fragment()
        .ok_or_else(|| MobileError::InvalidPayload("missing #pair= fragment".into()))?;
    let grant = fragment
        .strip_prefix("pair=")
        .ok_or_else(|| MobileError::InvalidPayload("missing #pair= grant".into()))?
        .trim()
        .to_string();
    if grant.is_empty() {
        return Err(MobileError::InvalidPayload("empty grant".into()));
    }

    let mut base = url.clone();
    base.set_fragment(None);
    let base_str = base.to_string();
    let base_str = base_str.trim_end_matches('/');
    if base.scheme() != "http" {
        // An https endpoint without a pin cannot be verified: refuse rather
        // than downgrade. The desktop must emit the v1 payload with `cert_sha256`.
        return Err(MobileError::MissingCertPin);
    }
    let base_url = Url::parse(base_str)
        .map_err(|e| MobileError::InvalidPayload(format!("bad base URL: {e}")))?;
    let candidate = EndpointCandidate::new(infer_transport(&base_url), base_str);

    Ok(PairingPlan {
        grant,
        profile: EndpointProfile {
            gateway_id: url.host_str().unwrap_or_default().to_string(),
            candidates: vec![candidate],
            tls_policy: TlsPolicy::Plain,
        },
    })
}

/// Builds the TLS policy from an optional pin, refusing encrypted endpoints
/// that carry none.
fn policy_from_pin(
    pin: Option<&str>,
    endpoints: &[EndpointCandidate],
) -> Result<TlsPolicy, MobileError> {
    if let Some(pin) = pin {
        return Ok(TlsPolicy::PinnedCertSha256(parse_sha256_pin(pin)?));
    }
    let encrypted = endpoints
        .iter()
        .any(|c| c.base_url.starts_with("https://") || c.base_url.starts_with("wss://"));
    if encrypted {
        return Err(MobileError::MissingCertPin);
    }
    Ok(TlsPolicy::Plain)
}

fn validate_candidate(candidate: &EndpointCandidate) -> Result<(), MobileError> {
    let url = Url::parse(&candidate.base_url)
        .map_err(|e| MobileError::InvalidPayload(format!("bad endpoint: {e}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(MobileError::InvalidPayload(format!(
            "unsupported endpoint scheme '{}'",
            url.scheme()
        )));
    }
    Ok(())
}

/// Infers the transport kind of a single-endpoint payload from its URL host.
///
/// From the phone's point of view `127.0.0.1` is reachable only through
/// `adb reverse`, so loopback maps to [`TransportKind::UsbAdb`]. Ambiguous
/// private ranges (e.g. `192.168.42.x` USB tethering) cannot be distinguished
/// from ordinary LAN hosts in the legacy payload; the v1 payload carries
/// explicit kinds instead.
pub(crate) fn infer_transport(url: &Url) -> TransportKind {
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    if matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]") {
        return TransportKind::UsbAdb;
    }
    if host.ends_with(".ts.net") {
        return TransportKind::Tailscale;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) if v4.is_loopback() => TransportKind::UsbAdb,
            std::net::IpAddr::V4(v4) if v4.is_link_local() => TransportKind::UsbTether,
            std::net::IpAddr::V4(v4)
                if v4.octets()[0] == 100 && (v4.octets()[1] & 0xC0) == 0x40 =>
            {
                TransportKind::Tailscale // 100.64.0.0/10 (CGNAT used by Tailscale)
            }
            std::net::IpAddr::V4(v4) if v4.is_private() => TransportKind::Lan,
            _ => TransportKind::Lan,
        };
    }
    TransportKind::Lan
}

/// Serializes the non-secret parts of an [`EndpointProfile`] for local storage.
pub(crate) fn encode_paired_profile(profile: &EndpointProfile) -> Result<String, MobileError> {
    let cert_sha256 = match profile.tls_policy {
        TlsPolicy::PinnedCertSha256(pin) => Some(oxidite_client::format_cert_pin(&pin)),
        TlsPolicy::Plain => None,
    };
    serde_json::to_string(&PairedProfile {
        gateway_id: profile.gateway_id.clone(),
        candidates: profile.candidates.clone(),
        cert_sha256,
    })
    .map_err(|e| MobileError::Internal(format!("encode profile: {e}")))
}

/// Restores an [`EndpointProfile`] previously produced by [`encode_paired_profile`].
pub(crate) fn parse_paired_profile(json: &str) -> Result<EndpointProfile, MobileError> {
    let paired: PairedProfile = serde_json::from_str(json)
        .map_err(|e| MobileError::InvalidPayload(format!("bad profile JSON: {e}")))?;
    if paired.candidates.is_empty() {
        return Err(MobileError::InvalidPayload("no endpoints".into()));
    }
    for candidate in &paired.candidates {
        validate_candidate(candidate)?;
    }
    let tls_policy = policy_from_pin(paired.cert_sha256.as_deref(), &paired.candidates)?;
    Ok(EndpointProfile {
        gateway_id: paired.gateway_id,
        candidates: paired.candidates,
        tls_policy,
    })
}

/// Races every candidate of `profile` and returns the fastest endpoint that
/// passes the profile's TLS policy (Happy Eyeballs, see
/// [`oxidite_client::endpoint::race_endpoints`]).
pub(crate) async fn race_profile(
    profile: &EndpointProfile,
    timeout: Duration,
) -> Result<SelectedEndpoint, MobileError> {
    race_endpoints(profile, timeout).await.map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64url(json: &str) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json)
    }

    #[test]
    fn legacy_loopback_url_maps_to_usb_adb() {
        let plan = parse_pairing_payload("http://127.0.0.1:8787/#pair=eg_abc_123").expect("parses");
        assert_eq!(plan.grant, "eg_abc_123");
        assert_eq!(plan.profile.candidates.len(), 1);
        assert_eq!(plan.profile.candidates[0].kind, TransportKind::UsbAdb);
        assert_eq!(plan.profile.candidates[0].base_url, "http://127.0.0.1:8787");
        assert_eq!(plan.profile.tls_policy, TlsPolicy::Plain);
    }

    #[test]
    fn legacy_lan_and_tailscale_urls_map_to_transports() {
        let lan = parse_pairing_payload("http://192.168.1.10:8787/#pair=eg_x").expect("parses");
        assert_eq!(lan.profile.candidates[0].kind, TransportKind::Lan);

        let ts = parse_pairing_payload("http://box.tail1234.ts.net/#pair=eg_x").expect("parses");
        assert_eq!(ts.profile.candidates[0].kind, TransportKind::Tailscale);

        let cgnat = parse_pairing_payload("http://100.64.0.9:8787/#pair=eg_x").expect("parses");
        assert_eq!(cgnat.profile.candidates[0].kind, TransportKind::Tailscale);
    }

    /// Legacy payload has no pin: an https endpoint must be refused, never
    /// trusted blindly.
    #[test]
    fn legacy_https_without_pin_is_rejected() {
        let err =
            parse_pairing_payload("https://victus.tail999.ts.net/#pair=eg_x").expect_err("rejects");
        assert!(matches!(err, MobileError::MissingCertPin), "{err:?}");
    }

    #[test]
    fn v1_payload_round_trips_with_pin_and_order() {
        let json = serde_json::json!({
            "grant": "eg_deadbeef",
            "gateway_id": "gw-1",
            "endpoints": [
                {"kind": "UsbAdb", "base_url": "https://127.0.0.1:8443"},
                {"kind": "Lan", "base_url": "https://192.168.1.10:8443"},
                {"kind": "Tailscale", "base_url": "https://box.ts.net:8443"},
            ],
            "cert_sha256": "a".repeat(64),
        })
        .to_string();
        let payload = format!("oxidite-pair://v1?d={}", b64url(&json));
        let plan = parse_pairing_payload(&payload).expect("parses");
        assert_eq!(plan.grant, "eg_deadbeef");
        assert_eq!(plan.profile.gateway_id, "gw-1");
        assert_eq!(plan.profile.candidates.len(), 3);
        assert_eq!(plan.profile.candidates[0].kind, TransportKind::UsbAdb);
        let TlsPolicy::PinnedCertSha256(pin) = plan.profile.tls_policy else {
            panic!("expected pinned policy");
        };
        assert_eq!(
            oxidite_client::format_cert_pin(&pin),
            format!("sha256:{}", "a".repeat(64))
        );

        // Persistence round trip keeps the pin and endpoints intact.
        let encoded = encode_paired_profile(&plan.profile).expect("encodes");
        let restored = parse_paired_profile(&encoded).expect("restores");
        assert_eq!(restored.gateway_id, plan.profile.gateway_id);
        assert_eq!(restored.candidates, plan.profile.candidates);
        assert_eq!(restored.tls_policy, plan.profile.tls_policy);
    }

    #[test]
    fn v1_https_endpoints_without_pin_are_rejected() {
        let json = serde_json::json!({
            "grant": "eg_x",
            "endpoints": [{"kind": "Lan", "base_url": "https://192.168.1.10:8443"}],
        })
        .to_string();
        let payload = format!("oxidite-pair://v1?d={}", b64url(&json));
        let err = parse_pairing_payload(&payload).expect_err("rejects");
        assert!(matches!(err, MobileError::MissingCertPin), "{err:?}");
    }

    #[test]
    fn v1_plain_http_endpoints_needing_no_pin_are_accepted() {
        let json = serde_json::json!({
            "grant": "eg_x",
            "endpoints": [{"kind": "UsbAdb", "base_url": "http://127.0.0.1:8787"}],
        })
        .to_string();
        let payload = format!("oxidite-pair://v1?d={}", b64url(&json));
        let plan = parse_pairing_payload(&payload).expect("parses");
        assert_eq!(plan.profile.tls_policy, TlsPolicy::Plain);
    }

    #[test]
    fn malformed_payloads_are_rejected_with_clear_errors() {
        assert!(matches!(
            parse_pairing_payload("not a payload"),
            Err(MobileError::InvalidPayload(_))
        ));
        assert!(matches!(
            parse_pairing_payload("oxidite-pair://v1?d=!!!"),
            Err(MobileError::InvalidPayload(_))
        ));
        assert!(matches!(
            parse_pairing_payload("oxidite-pair://v2?d=abc"),
            Err(MobileError::InvalidPayload(_))
        ));
        assert!(matches!(
            parse_pairing_payload("http://127.0.0.1:1/#nonsense"),
            Err(MobileError::InvalidPayload(_))
        ));
        // Empty grant in v1 payload.
        let json = serde_json::json!({
            "grant": "",
            "endpoints": [{"kind": "Lan", "base_url": "http://192.168.1.10:8787"}],
        })
        .to_string();
        assert!(matches!(
            parse_pairing_payload(&format!("oxidite-pair://v1?d={}", b64url(&json))),
            Err(MobileError::InvalidPayload(_))
        ));
    }

    /// Pinned TLS mismatch rejection: a pinned profile must refuse to probe a
    /// plaintext endpoint (the probe fails instead of downgrading).
    #[tokio::test]
    async fn pinned_profile_refuses_plaintext_endpoint() {
        let profile = EndpointProfile {
            gateway_id: "gw".into(),
            candidates: vec![EndpointCandidate::new(
                TransportKind::Lan,
                "http://127.0.0.1:1",
            )],
            tls_policy: TlsPolicy::PinnedCertSha256([0x42; 32]),
        };
        let err = race_profile(&profile, Duration::from_millis(500))
            .await
            .expect_err("rejects");
        assert!(
            matches!(err, MobileError::NoReachableEndpoint { attempts: 1 }),
            "{err:?}"
        );
    }
}
