//! Multi-transport endpoint profiles and Happy-Eyeballs racing for direct connectivity.

use crate::ClientError;
use crate::tls::{TlsPolicy, connect_stream};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::task::JoinSet;
use url::Url;

/// Physical/overlay transport backing a gateway endpoint candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TransportKind {
    /// Local loopback (`127.0.0.1` / `::1`) on the same machine.
    Loopback,
    /// Android USB cable via `adb reverse`.
    UsbAdb,
    /// USB tethering / RNDIS / Personal Hotspot over cable.
    UsbTether,
    /// Same Wi-Fi / LAN (direct IP or mDNS hostname).
    Lan,
    /// Optional private Tailscale Serve endpoint.
    Tailscale,
}

impl TransportKind {
    /// Lower value indicates higher preference when racing candidates.
    #[must_use]
    pub const fn priority(self) -> u8 {
        match self {
            Self::Loopback => 0,
            Self::UsbAdb => 1,
            Self::UsbTether => 2,
            Self::Lan => 3,
            Self::Tailscale => 4,
        }
    }
}

/// A single reachable address for a paired Oxidite gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointCandidate {
    pub kind: TransportKind,
    /// Base HTTP(S) URL without trailing slash (e.g. `https://192.168.1.10:8443`).
    pub base_url: String,
}

impl EndpointCandidate {
    #[must_use]
    pub fn new(kind: TransportKind, base_url: impl Into<String>) -> Self {
        let mut s = base_url.into();
        while s.ends_with('/') {
            s.pop();
        }
        Self { kind, base_url: s }
    }
}

/// Paired gateway profile holding ordered direct-connect endpoints and optional cert pin.
#[derive(Debug, Clone)]
pub struct EndpointProfile {
    pub gateway_id: String,
    pub candidates: Vec<EndpointCandidate>,
    pub tls_policy: TlsPolicy,
}

impl EndpointProfile {
    /// Returns candidates sorted by transport priority.
    #[must_use]
    pub fn sorted_candidates(&self) -> Vec<EndpointCandidate> {
        let mut sorted = self.candidates.clone();
        sorted.sort_by_key(|c| c.kind.priority());
        sorted
    }
}

/// Winning endpoint returned by [`race_endpoints`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedEndpoint {
    pub candidate: EndpointCandidate,
    pub base_url: Url,
    pub rtt: Duration,
}

/// Concurrently probes every candidate endpoint (TCP + TLS pin verification) and returns the
/// fastest reachable one. All remaining in-flight probes are cancelled as soon as a winner is
/// selected.
///
/// Priority tie-breaking: candidates are started in priority order with a tiny 25 ms stagger per
/// lower-priority tier so a healthy USB or LAN link beats a slightly faster remote relay.
pub async fn race_endpoints(
    profile: &EndpointProfile,
    per_endpoint_timeout: Duration,
) -> Result<SelectedEndpoint, ClientError> {
    let candidates = profile.sorted_candidates();
    let total = candidates.len();
    if total == 0 {
        return Err(ClientError::NoReachableEndpoint { attempts: 0 });
    }

    let mut set = JoinSet::new();
    for (idx, candidate) in candidates.into_iter().enumerate() {
        let tls_policy = profile.tls_policy.clone();
        let stagger = Duration::from_millis((idx as u64).saturating_mul(25));
        set.spawn(async move {
            if !stagger.is_zero() {
                tokio::time::sleep(stagger).await;
            }
            let url = Url::parse(&candidate.base_url)
                .map_err(|e| ClientError::InvalidUrl(e.to_string()))?;
            let started = std::time::Instant::now();
            let _stream = connect_stream(&url, &tls_policy, per_endpoint_timeout).await?;
            Ok::<SelectedEndpoint, ClientError>(SelectedEndpoint {
                candidate,
                base_url: url,
                rtt: started.elapsed(),
            })
        });
    }

    while let Some(joined) = set.join_next().await {
        if let Ok(Ok(selected)) = joined {
            set.abort_all();
            return Ok(selected);
        }
    }

    Err(ClientError::NoReachableEndpoint { attempts: total })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_candidates_by_transport_priority() {
        let profile = EndpointProfile {
            gateway_id: "gw-1".into(),
            candidates: vec![
                EndpointCandidate::new(TransportKind::Tailscale, "https://box.ts.net/"),
                EndpointCandidate::new(TransportKind::Lan, "https://192.168.1.5:8443"),
                EndpointCandidate::new(TransportKind::UsbAdb, "https://127.0.0.1:8443"),
            ],
            tls_policy: TlsPolicy::Plain,
        };
        let ordered = profile.sorted_candidates();
        assert_eq!(ordered[0].kind, TransportKind::UsbAdb);
        assert_eq!(ordered[1].kind, TransportKind::Lan);
        assert_eq!(ordered[2].kind, TransportKind::Tailscale);
        assert_eq!(ordered[2].base_url, "https://box.ts.net");
    }
}
