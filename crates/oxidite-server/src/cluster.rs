//! Cross-node session routing.
//!
//! A session lives on exactly one gateway (the holder of its lease in the shared `SessionDirectory`).
//! When a client attaches through a *different* gateway, that gateway opens a WebSocket to the owning
//! node, authenticates with the shared cluster secret, attaches on the client's behalf and then bridges
//! the two connections: session-scoped client messages go to the owner, and everything the owner sends
//! (snapshots, output, presence, exit) goes back to the client unchanged.
//!
//! Trust model:
//! * The gateway the client talked to authenticates the user and decides the attach mode. The owner
//!   trusts that decision because the caller proves knowledge of `OXIDITE_CLUSTER_TOKEN`.
//! * A cluster connection may only attach to and control sessions that are hosted *on the node it
//!   reached*. It cannot create sessions, answer SSH prompts, or be forwarded again (no routing loops).
//! * Peers are a static registry (`OXIDITE_PEERS`). Plain `http` peers are only accepted on loopback;
//!   `https` peers are verified against the CA bundle in `OXIDITE_PEER_CA`.
//! * Everything is bounded: connect/handshake/send timeouts, a bounded outbound queue, a bounded
//!   message size, and an idle timeout that tears the link down when the owner goes silent.

use futures_util::{SinkExt, StreamExt};
use oxidite_proto::{
    AttachMode, ClientMsg, Offset, PROTOCOL_VERSION, ServerMsg, SessionId, pack_client_msg,
    unpack_server_msg,
};
use rustls_pki_types::CertificateDer;
use rustls_pki_types::ServerName;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{WebSocketStream, client_async_with_config};

/// Time allowed to establish TCP + TLS to a peer.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Time allowed for the peer to answer our `Hello` with `Welcome`.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Time allowed to hand one message to a stalled peer before the link is declared lost.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// A healthy owner pings every 15s; silence for this long means the link is dead.
const PEER_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// Time allowed to flush queued messages when a link is closed deliberately.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// Client-to-owner messages queued per link.
const OUTBOUND_QUEUE: usize = 64;
/// Largest WebSocket message accepted from a peer (repaint snapshots are the biggest).
const MAX_PEER_MESSAGE: usize = 16 * 1024 * 1024;
/// Upper bound on configured peers.
const MAX_PEERS: usize = 64;
/// Shorter secrets are rejected: this token authorises control of every session on the node.
const MIN_CLUSTER_TOKEN_LEN: usize = 16;

#[derive(Debug, thiserror::Error)]
pub enum ClusterError {
    #[error("invalid cluster configuration: {0}")]
    Config(String),
    #[error("no address is configured for node {0}")]
    UnknownPeer(String),
    #[error("could not connect to node {node}: {reason}")]
    Connect { node: String, reason: String },
    #[error("node {node} rejected the connection: {reason}")]
    Rejected { node: String, reason: String },
}

/// Address of a peer gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    /// Host without IPv6 brackets.
    pub host: String,
    pub port: u16,
    pub tls: bool,
}

impl Peer {
    fn host_port(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// Cluster routing configuration. Cheap to share behind an `Arc`.
pub struct ClusterConfig {
    token: String,
    peers: HashMap<String, Peer>,
    tls: Option<TlsConnector>,
}

impl ClusterConfig {
    /// Builds a configuration. `peer_ca` is a PEM bundle used to verify `https` peers.
    pub fn new(
        token: String,
        peers: HashMap<String, Peer>,
        peer_ca: Option<&Path>,
    ) -> Result<Self, ClusterError> {
        if token.len() < MIN_CLUSTER_TOKEN_LEN {
            return Err(ClusterError::Config(format!(
                "OXIDITE_CLUSTER_TOKEN must be at least {MIN_CLUSTER_TOKEN_LEN} characters"
            )));
        }
        if peers.len() > MAX_PEERS {
            return Err(ClusterError::Config(format!(
                "at most {MAX_PEERS} peers are supported"
            )));
        }
        let tls = match peer_ca {
            Some(path) => Some(build_tls_connector(path)?),
            None => None,
        };
        if tls.is_none() && peers.values().any(|p| p.tls) {
            return Err(ClusterError::Config(
                "https peers need OXIDITE_PEER_CA (PEM bundle used to verify them)".into(),
            ));
        }
        Ok(Self { token, peers, tls })
    }

    /// Reads `OXIDITE_CLUSTER_TOKEN`, `OXIDITE_PEERS` and `OXIDITE_PEER_CA`.
    ///
    /// Returns `None` when cluster routing is not configured, which keeps single-node runs unchanged.
    /// `own_node` is dropped from the peer list so every node can share one `OXIDITE_PEERS` value.
    pub fn from_env(own_node: &str) -> Result<Option<Self>, ClusterError> {
        let token = std::env::var("OXIDITE_CLUSTER_TOKEN")
            .ok()
            .filter(|t| !t.is_empty());
        let spec = std::env::var("OXIDITE_PEERS")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let Some(token) = token else {
            if spec.is_some() {
                return Err(ClusterError::Config(
                    "OXIDITE_PEERS is set but OXIDITE_CLUSTER_TOKEN is not".into(),
                ));
            }
            return Ok(None);
        };
        let mut peers = match spec {
            Some(spec) => parse_peers(&spec)?,
            None => HashMap::new(),
        };
        peers.remove(own_node);
        let ca = std::env::var("OXIDITE_PEER_CA")
            .ok()
            .filter(|p| !p.is_empty());
        Self::new(token, peers, ca.as_deref().map(Path::new)).map(Some)
    }

    /// Node ids this node can route to.
    pub fn peer_nodes(&self) -> Vec<&str> {
        let mut nodes: Vec<&str> = self.peers.keys().map(String::as_str).collect();
        nodes.sort_unstable();
        nodes
    }

    /// Constant-time check of a presented `Hello` token against the cluster secret.
    pub fn is_cluster_token(&self, presented: &str) -> bool {
        constant_time_eq(self.token.as_bytes(), presented.as_bytes())
    }

    /// Opens a link to `node`, authenticates, and attaches to `session` there.
    ///
    /// Owner output is forwarded into `to_client`. When the link later dies, `link_id` is sent on `lost`.
    #[allow(clippy::too_many_arguments)]
    pub async fn attach_remote(
        &self,
        node: &str,
        session: SessionId,
        last_offset: Option<Offset>,
        mode: AttachMode,
        link_id: u64,
        to_client: mpsc::Sender<ServerMsg>,
        lost: mpsc::Sender<u64>,
    ) -> Result<RemoteLink, ClusterError> {
        let peer = self
            .peers
            .get(node)
            .ok_or_else(|| ClusterError::UnknownPeer(node.to_string()))?;
        let connect_err = |reason: String| ClusterError::Connect {
            node: node.to_string(),
            reason,
        };

        let mut ws = tokio::time::timeout(CONNECT_TIMEOUT, self.connect(peer))
            .await
            .map_err(|_| connect_err("connection timed out".into()))?
            .map_err(connect_err)?;

        send_msg(
            &mut ws,
            &ClientMsg::Hello {
                protocol_version: PROTOCOL_VERSION,
                token: self.token.clone(),
            },
        )
        .await
        .map_err(connect_err)?;
        self.expect_welcome(&mut ws, node).await?;
        send_msg(
            &mut ws,
            &ClientMsg::Attach {
                session,
                last_offset,
                mode,
            },
        )
        .await
        .map_err(connect_err)?;

        let (mut sink, mut stream) = ws.split();
        let (out_tx, mut out_rx) = mpsc::channel::<Out>(OUTBOUND_QUEUE);

        let lost_w = lost.clone();
        let writer = tokio::spawn(async move {
            while let Some(out) = out_rx.recv().await {
                let frame = match out {
                    Out::Msg(msg) => match pack_client_msg(&msg) {
                        Ok(bytes) => Message::Binary(bytes),
                        Err(_) => continue,
                    },
                    Out::Pong(payload) => Message::Pong(payload),
                    // Everything queued before this has been written; finish the connection.
                    Out::Close => break,
                };
                if sink.send(frame).await.is_err() {
                    let _ = lost_w.try_send(link_id);
                    return;
                }
            }
            let _ = sink.close().await;
        });

        let pong_tx = out_tx.clone();
        let reader = tokio::spawn(async move {
            loop {
                match tokio::time::timeout(PEER_IDLE_TIMEOUT, stream.next()).await {
                    Ok(Some(Ok(Message::Binary(bytes)))) => match unpack_server_msg(&bytes) {
                        Ok(msg) => {
                            // Bounded channel: a slow client back-pressures the owner's TCP stream.
                            if to_client.send(msg).await.is_err() {
                                return; // the client is gone; nothing to report
                            }
                        }
                        Err(_) => break,
                    },
                    Ok(Some(Ok(Message::Ping(payload)))) => {
                        // The owner expects a Pong at least every 45s or it drops us.
                        let queued =
                            tokio::time::timeout(SEND_TIMEOUT, pong_tx.send(Out::Pong(payload)))
                                .await;
                        if !matches!(queued, Ok(Ok(()))) {
                            break;
                        }
                    }
                    Ok(Some(Ok(Message::Pong(_) | Message::Text(_) | Message::Frame(_)))) => {}
                    Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) | Err(_) => break,
                }
            }
            let _ = lost.try_send(link_id);
        });

        Ok(RemoteLink {
            id: link_id,
            session,
            node: node.to_string(),
            out: out_tx,
            writer: Some(writer),
            reader,
        })
    }

    async fn connect(&self, peer: &Peer) -> Result<WebSocketStream<Box<dyn Io>>, String> {
        let tcp = TcpStream::connect((peer.host.as_str(), peer.port))
            .await
            .map_err(|e| format!("tcp connect failed: {e}"))?;
        let _ = tcp.set_nodelay(true);

        let io: Box<dyn Io> = if peer.tls {
            let connector = self
                .tls
                .as_ref()
                .ok_or_else(|| "TLS peer without a CA bundle".to_string())?;
            let name = ServerName::try_from(peer.host.clone())
                .map_err(|_| "peer host is not a valid TLS server name".to_string())?;
            let tls = connector
                .connect(name, tcp)
                .await
                .map_err(|e| format!("TLS handshake failed: {e}"))?;
            Box::new(tls)
        } else {
            Box::new(tcp)
        };

        let scheme = if peer.tls { "wss" } else { "ws" };
        let request = format!("{scheme}://{}/ws", peer.host_port())
            .into_client_request()
            .map_err(|e| format!("bad peer url: {e}"))?;
        let config = WebSocketConfig {
            max_message_size: Some(MAX_PEER_MESSAGE),
            max_frame_size: Some(MAX_PEER_MESSAGE),
            ..Default::default()
        };
        let (ws, _) = client_async_with_config(request, io, Some(config))
            .await
            .map_err(|e| format!("websocket handshake failed: {e}"))?;
        Ok(ws)
    }

    async fn expect_welcome(
        &self,
        ws: &mut WebSocketStream<Box<dyn Io>>,
        node: &str,
    ) -> Result<(), ClusterError> {
        let rejected = |reason: String| ClusterError::Rejected {
            node: node.to_string(),
            reason,
        };
        let wait = async {
            loop {
                match ws.next().await {
                    Some(Ok(Message::Binary(bytes))) => {
                        return match unpack_server_msg(&bytes) {
                            Ok(ServerMsg::Welcome { .. }) => Ok(()),
                            Ok(ServerMsg::Error { message, .. }) => Err(rejected(message)),
                            Ok(_) | Err(_) => Err(rejected("unexpected handshake reply".into())),
                        };
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(_)) | Some(Err(_)) | None => {
                        return Err(rejected("connection closed during handshake".into()));
                    }
                }
            }
        };
        tokio::time::timeout(HANDSHAKE_TIMEOUT, wait)
            .await
            .map_err(|_| rejected("handshake timed out".into()))?
    }
}

/// A live bridge to the node that owns a session. Dropping it closes the connection to the owner.
pub struct RemoteLink {
    id: u64,
    session: SessionId,
    node: String,
    out: mpsc::Sender<Out>,
    writer: Option<JoinHandle<()>>,
    reader: JoinHandle<()>,
}

impl RemoteLink {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn session(&self) -> SessionId {
        self.session
    }

    pub fn node(&self) -> &str {
        &self.node
    }

    /// Queues a client message for the owner. `false` means the link is gone or stalled.
    pub async fn send(&self, msg: ClientMsg) -> bool {
        matches!(
            tokio::time::timeout(SEND_TIMEOUT, self.out.send(Out::Msg(msg))).await,
            Ok(Ok(()))
        )
    }

    /// Delivers everything already queued (e.g. a final `Kill`), then closes the connection to the
    /// owner. Bounded: a stalled owner cannot hold the caller for more than `CLOSE_TIMEOUT`.
    pub async fn close(mut self) {
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, self.out.send(Out::Close)).await;
        if let Some(writer) = self.writer.take() {
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, writer).await;
        }
        // `Drop` stops the reader and any writer that did not finish in time.
    }
}

impl Drop for RemoteLink {
    fn drop(&mut self) {
        if let Some(writer) = &self.writer {
            writer.abort();
        }
        self.reader.abort();
    }
}

enum Out {
    Msg(ClientMsg),
    Pong(Vec<u8>),
    Close,
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

async fn send_msg(ws: &mut WebSocketStream<Box<dyn Io>>, msg: &ClientMsg) -> Result<(), String> {
    let bytes = pack_client_msg(msg).map_err(|e| format!("encode failed: {e}"))?;
    tokio::time::timeout(SEND_TIMEOUT, ws.send(Message::Binary(bytes)))
        .await
        .map_err(|_| "send timed out".to_string())?
        .map_err(|e| format!("send failed: {e}"))
}

fn build_tls_connector(ca_path: &Path) -> Result<TlsConnector, ClusterError> {
    use rustls_pki_types::pem::PemObject;

    let certs = CertificateDer::pem_file_iter(ca_path)
        .map_err(|e| ClusterError::Config(format!("OXIDITE_PEER_CA {}: {e}", ca_path.display())))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| ClusterError::Config(format!("OXIDITE_PEER_CA {}: {e}", ca_path.display())))?;
    let mut roots = RootCertStore::empty();
    let (added, _ignored) = roots.add_parsable_certificates(certs);
    if added == 0 {
        return Err(ClusterError::Config(format!(
            "OXIDITE_PEER_CA {} contains no usable certificates",
            ca_path.display()
        )));
    }
    let config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

/// Parses `node-id=https://host:port,node-id=http://127.0.0.1:port,...`.
pub fn parse_peers(spec: &str) -> Result<HashMap<String, Peer>, ClusterError> {
    let mut peers = HashMap::new();
    // Error messages never echo the url: it is operator input that could carry credentials.
    for (index, entry) in spec
        .split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .enumerate()
    {
        let (node, url) = entry.split_once('=').ok_or_else(|| {
            ClusterError::Config(format!("peer entry #{} is not node-id=url", index + 1))
        })?;
        let node = node.trim();
        if node.is_empty() {
            return Err(ClusterError::Config("peer node id is empty".into()));
        }
        let peer = parse_peer_url(url.trim(), node)?;
        if peers.insert(node.to_string(), peer).is_some() {
            return Err(ClusterError::Config(format!(
                "node {node} is listed more than once"
            )));
        }
    }
    if peers.len() > MAX_PEERS {
        return Err(ClusterError::Config(format!(
            "at most {MAX_PEERS} peers are supported"
        )));
    }
    Ok(peers)
}

fn parse_peer_url(url: &str, node: &str) -> Result<Peer, ClusterError> {
    let bad = |why: &str| ClusterError::Config(format!("peer {node}: {why}"));
    let uri: axum::http::Uri = url.parse().map_err(|_| bad("not a valid url"))?;
    if uri.authority().is_some_and(|a| a.as_str().contains('@')) {
        return Err(bad("url must not contain credentials"));
    }
    let tls = match uri.scheme_str() {
        Some("https") => true,
        Some("http") => false,
        _ => return Err(bad("scheme must be http or https")),
    };
    if uri.path_and_query().is_some_and(|pq| pq.as_str() != "/") {
        return Err(bad("must not contain a path or query"));
    }
    let host = uri
        .host()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| bad("missing host"))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
    if !tls && !is_loopback_host(&host) {
        return Err(bad(
            "plain http peers are only allowed on loopback; use https for remote nodes",
        ));
    }
    Ok(Peer { host, port, tls })
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_peer_list() {
        let peers = parse_peers(
            "n1=https://gateway-1:3030, n2=http://127.0.0.1:3031 ,n3=https://[::1]:9443",
        )
        .unwrap();
        assert_eq!(
            peers["n1"],
            Peer {
                host: "gateway-1".into(),
                port: 3030,
                tls: true
            }
        );
        assert_eq!(
            peers["n2"],
            Peer {
                host: "127.0.0.1".into(),
                port: 3031,
                tls: false
            }
        );
        assert_eq!(peers["n3"].host, "::1");
        assert_eq!(peers["n3"].host_port(), "[::1]:9443");
    }

    #[test]
    fn default_ports_follow_the_scheme() {
        let peers = parse_peers("a=https://example.internal,b=http://localhost").unwrap();
        assert_eq!(peers["a"].port, 443);
        assert_eq!(peers["b"].port, 80);
    }

    #[test]
    fn rejects_malformed_entries() {
        for bad in [
            "n1",
            "=https://h:1",
            "n1=ftp://h:1",
            "n1=https://",
            "n1=https://h:1/ws",
            "n1=https://h:1,n1=https://h:2",
        ] {
            assert!(parse_peers(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn config_errors_never_echo_peer_urls_or_credentials() {
        for spec in [
            "n1=https://user:hunter2@host:3030",
            "https://user:hunter2@host:3030",
            "n1=ftp://user:hunter2@host:3030",
            "n1=http://user:hunter2@10.0.0.5:3030/x",
        ] {
            let err = parse_peers(spec)
                .expect_err("should be rejected")
                .to_string();
            assert!(!err.contains("hunter2"), "{err}");
            assert!(!err.contains("user:"), "{err}");
        }
        let err = parse_peers("n1=https://user:pw@host:1")
            .unwrap_err()
            .to_string();
        assert!(err.contains("credentials"), "{err}");
    }

    #[test]
    fn plain_http_is_loopback_only() {
        assert!(parse_peers("n=http://10.0.0.5:3030").is_err());
        assert!(parse_peers("n=http://gateway-1:3030").is_err());
        assert!(parse_peers("n=http://127.0.0.1:3030").is_ok());
        assert!(parse_peers("n=http://localhost:3030").is_ok());
    }

    #[test]
    fn short_cluster_tokens_are_refused() {
        let err = ClusterConfig::new("short".into(), HashMap::new(), None)
            .err()
            .unwrap();
        assert!(err.to_string().contains("at least"));
    }

    #[test]
    fn https_peers_require_a_ca_bundle() {
        let peers = parse_peers("n=https://gateway-1:3030").unwrap();
        let err = ClusterConfig::new("0123456789abcdef".into(), peers, None)
            .err()
            .unwrap();
        assert!(err.to_string().contains("OXIDITE_PEER_CA"));
    }

    #[test]
    fn cluster_token_comparison_is_exact() {
        let cfg = ClusterConfig::new("0123456789abcdef".into(), HashMap::new(), None).unwrap();
        assert!(cfg.is_cluster_token("0123456789abcdef"));
        assert!(!cfg.is_cluster_token("0123456789abcdeg"));
        assert!(!cfg.is_cluster_token("0123456789abcde"));
        assert!(!cfg.is_cluster_token(""));
    }
}
