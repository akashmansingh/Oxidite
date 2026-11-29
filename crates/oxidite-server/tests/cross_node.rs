//! Cross-node session routing: a client attached to gateway-2 drives a session that lives on gateway-1.
//!
//! Two real gateways share one `SessionDirectory`; a scripted "fake owner" node is used where the exact
//! wire behaviour, TLS verification or failure handling needs to be pinned down deterministically.

use futures_util::{SinkExt, StreamExt};
use oxidite_directory::{InMemoryDirectory, SessionDirectory};
use oxidite_proto::{
    AttachMode, ClientMsg, ErrorCode, PROTOCOL_VERSION, ReplayStart, ServerMsg, SessionId,
    TermSize, pack_client_msg, pack_server_msg, unpack_client_msg, unpack_server_msg,
};
use oxidite_server::cluster::{ClusterConfig, parse_peers};
use oxidite_server::{AppState, create_app};
use oxidite_session::manager::SessionManager;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const ADMIN_TOKEN: &str = "admin-token-for-cross-node-tests";
const CLUSTER_TOKEN: &str = "cluster-token-for-cross-node-tests";
const LEASE: Duration = Duration::from_secs(60);
const WAIT: Duration = Duration::from_secs(5);

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

fn make_state(
    node: &str,
    directory: Arc<dyn SessionDirectory>,
    cluster: Option<Arc<ClusterConfig>>,
) -> AppState {
    AppState {
        manager: SessionManager::new(),
        token: ADMIN_TOKEN.to_string(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: oxidite_server::security::SecurityConfig::default(),
        auth: oxidite_server::auth::UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: oxidite_server::security::RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: node.to_string(),
        directory,
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster,
    }
}

async fn bind() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    (listener, addr)
}

/// Starts a gateway on an already-bound listener and returns a handle to its state.
fn serve(listener: TcpListener, state: AppState) -> AppState {
    let app = create_app(state.clone());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    state
}

fn cluster_for(peers: &str) -> Arc<ClusterConfig> {
    Arc::new(ClusterConfig::new(CLUSTER_TOKEN.into(), parse_peers(peers).unwrap(), None).unwrap())
}

async fn send(ws: &mut Ws, msg: ClientMsg) {
    ws.send(Message::Binary(pack_client_msg(&msg).unwrap()))
        .await
        .unwrap();
}

/// Next server message, or `None` once the connection is closed.
async fn recv_opt(ws: &mut Ws) -> Option<ServerMsg> {
    loop {
        match tokio::time::timeout(WAIT, ws.next())
            .await
            .expect("timed out waiting for the gateway")
        {
            Some(Ok(Message::Binary(b))) => return Some(unpack_server_msg(&b).unwrap()),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(_)) | Some(Err(_)) | None => return None,
        }
    }
}

async fn recv(ws: &mut Ws) -> ServerMsg {
    recv_opt(ws).await.expect("connection closed unexpectedly")
}

async fn connect(addr: SocketAddr, token: &str) -> Ws {
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    send(
        &mut ws,
        ClientMsg::Hello {
            protocol_version: PROTOCOL_VERSION,
            token: token.to_string(),
        },
    )
    .await;
    match recv(&mut ws).await {
        ServerMsg::Welcome { .. } => ws,
        other => panic!("expected Welcome, got {other:?}"),
    }
}

async fn attach(ws: &mut Ws, session: SessionId, mode: AttachMode) {
    send(
        ws,
        ClientMsg::Attach {
            session,
            last_offset: None,
            mode,
        },
    )
    .await;
}

/// Claims a lease for `session` as `node` without running a session there.
async fn lease(directory: &Arc<dyn SessionDirectory>, session: SessionId, node: &str) {
    directory.claim(session, node.into(), LEASE).await.unwrap();
}

fn shared_directory() -> Arc<dyn SessionDirectory> {
    Arc::new(InMemoryDirectory::new())
}

// ---------------------------------------------------------------------------------------------
// Real session on gateway-1, driven through gateway-2
// ---------------------------------------------------------------------------------------------

#[cfg(unix)]
#[tokio::test]
async fn input_and_output_round_trip_through_the_owning_gateway() {
    let directory = shared_directory();
    let (l1, a1) = bind().await;
    let (l2, a2) = bind().await;
    let cluster = cluster_for(&format!("node-1=http://{a1},node-2=http://{a2}"));
    let gw1 = serve(
        l1,
        make_state("node-1", directory.clone(), Some(cluster.clone())),
    );
    let gw2 = serve(l2, make_state("node-2", directory.clone(), Some(cluster)));

    // Create the session on gateway-1.
    let mut creator = connect(a1, ADMIN_TOKEN).await;
    send(
        &mut creator,
        ClientMsg::Create {
            backend: oxidite_proto::BackendSpec::LocalPty {
                shell: None,
                cwd: None,
            },
            size: TermSize { rows: 24, cols: 80 },
        },
    )
    .await;
    let session = match recv(&mut creator).await {
        ServerMsg::Created { session } => session,
        other => panic!("expected Created, got {other:?}"),
    };
    assert_eq!(
        directory.lookup(session).await.unwrap().unwrap().node,
        "node-1"
    );

    // Attach through gateway-2, which does not host it.
    let mut client = connect(a2, ADMIN_TOKEN).await;
    attach(&mut client, session, AttachMode::Writer).await;
    loop {
        match recv(&mut client).await {
            ServerMsg::Attached {
                session: s, mode, ..
            } => {
                assert_eq!(s, session);
                assert_eq!(mode, AttachMode::Writer);
                break;
            }
            ServerMsg::Error { message, .. } => panic!("attach failed: {message}"),
            _ => {}
        }
    }

    // The shell only prints MARK_42 if it really executed the line; the typed echo shows `$((6*7))`.
    send(
        &mut client,
        ClientMsg::Input(b"echo MARK_$((6*7))\n".to_vec()),
    )
    .await;
    let mut seen = Vec::new();
    loop {
        match recv(&mut client).await {
            ServerMsg::Output { bytes, .. } | ServerMsg::Snapshot { bytes, .. } => {
                seen.extend_from_slice(&bytes);
                if String::from_utf8_lossy(&seen).contains("MARK_42") {
                    break;
                }
            }
            ServerMsg::Error { message, .. } => panic!("session error: {message}"),
            _ => {}
        }
    }

    // The session only ever existed on gateway-1.
    assert!(gw1.manager.get(session).is_some());
    assert!(gw2.manager.get(session).is_none());

    // Leaving gateway-2 does not end the session; a new client resumes it through gateway-2 and sees
    // the earlier output replayed.
    send(&mut client, ClientMsg::Detach).await;
    while recv_opt(&mut client).await.is_some() {}
    assert!(gw1.manager.get(session).is_some());

    let mut resumed = connect(a2, ADMIN_TOKEN).await;
    attach(&mut resumed, session, AttachMode::Writer).await;
    let mut replay = Vec::new();
    loop {
        match recv(&mut resumed).await {
            ServerMsg::Output { bytes, .. } | ServerMsg::Snapshot { bytes, .. } => {
                replay.extend_from_slice(&bytes);
                if String::from_utf8_lossy(&replay).contains("MARK_42") {
                    break;
                }
            }
            ServerMsg::Error { message, .. } => panic!("resume failed: {message}"),
            _ => {}
        }
    }

    // Killing through the non-owner ends the session on its owner.
    send(&mut resumed, ClientMsg::Kill).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while gw1.manager.get(session).is_some() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "session was not killed on its owner"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// ---------------------------------------------------------------------------------------------
// Scripted owner node
// ---------------------------------------------------------------------------------------------

struct FakeOwner {
    addr: SocketAddr,
    /// Every client message the owner received, in order.
    seen: mpsc::UnboundedReceiver<ClientMsg>,
    /// Messages to push to the gateway. Dropping this closes the connection.
    push: mpsc::UnboundedSender<ServerMsg>,
}

/// Accepts one gateway connection (optionally over TLS), answers Hello/Attach, records everything.
async fn spawn_fake_owner(tls: Option<tokio_rustls::TlsAcceptor>) -> FakeOwner {
    let (listener, addr) = bind().await;
    let (seen_tx, seen) = mpsc::unbounded_channel();
    let (push, push_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        match tls {
            Some(acceptor) => {
                let Ok(stream) = acceptor.accept(tcp).await else {
                    return; // the gateway refused our certificate
                };
                let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                run_fake_owner(ws, seen_tx, push_rx).await;
            }
            None => {
                let ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                run_fake_owner(ws, seen_tx, push_rx).await;
            }
        }
    });
    FakeOwner { addr, seen, push }
}

async fn run_fake_owner<S>(
    mut ws: WebSocketStream<S>,
    seen: mpsc::UnboundedSender<ClientMsg>,
    mut push: mpsc::UnboundedReceiver<ServerMsg>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        tokio::select! {
            frame = ws.next() => match frame {
                Some(Ok(Message::Binary(bytes))) => {
                    let msg = unpack_client_msg(&bytes).unwrap();
                    let reply = match &msg {
                        ClientMsg::Hello { .. } => Some(ServerMsg::Welcome {
                            server_version: "fake-owner".into(),
                        }),
                        ClientMsg::Attach { session, mode, .. } => Some(ServerMsg::Attached {
                            session: *session,
                            mode: *mode,
                            start: ReplayStart::Snapshot { at: 0 },
                            client_id: Some("7".into()),
                        }),
                        _ => None,
                    };
                    let _ = seen.send(msg);
                    if let Some(reply) = reply {
                        let bytes = pack_server_msg(&reply).unwrap();
                        ws.send(Message::Binary(bytes)).await.unwrap();
                    }
                }
                Some(Ok(_)) => {}
                _ => return,
            },
            out = push.recv() => match out {
                Some(msg) => {
                    let bytes = pack_server_msg(&msg).unwrap();
                    ws.send(Message::Binary(bytes)).await.unwrap();
                }
                None => return, // drop the connection abruptly
            },
        }
    }
}

async fn next_seen(owner: &mut FakeOwner) -> ClientMsg {
    tokio::time::timeout(WAIT, owner.seen.recv())
        .await
        .expect("owner saw nothing in time")
        .expect("owner connection closed")
}

#[tokio::test]
async fn bridge_forwards_session_messages_in_order_and_relays_owner_output() {
    let directory = shared_directory();
    let mut owner = spawn_fake_owner(None).await;
    let (l, addr) = bind().await;
    let cluster = cluster_for(&format!("fake={}", format_args!("http://{}", owner.addr)));
    serve(l, make_state("node-2", directory.clone(), Some(cluster)));

    let session = SessionId::new_v4();
    lease(&directory, session, "fake").await;

    let mut client = connect(addr, ADMIN_TOKEN).await;
    send(
        &mut client,
        ClientMsg::Attach {
            session,
            last_offset: Some(42),
            mode: AttachMode::Writer,
        },
    )
    .await;
    assert!(matches!(
        recv(&mut client).await,
        ServerMsg::Attached { session: s, .. } if s == session
    ));

    // The owner was authenticated with the cluster secret, never the user's token.
    match next_seen(&mut owner).await {
        ClientMsg::Hello { token, .. } => {
            assert_eq!(token, CLUSTER_TOKEN);
            assert_ne!(token, ADMIN_TOKEN);
        }
        other => panic!("expected Hello, got {other:?}"),
    }
    match next_seen(&mut owner).await {
        ClientMsg::Attach {
            session: s,
            last_offset,
            mode,
        } => {
            assert_eq!(
                (s, last_offset, mode),
                (session, Some(42), AttachMode::Writer)
            );
        }
        other => panic!("expected Attach, got {other:?}"),
    }

    // Owner output reaches the client unchanged.
    owner
        .push
        .send(ServerMsg::Output {
            offset: 9,
            bytes: b"hello from the owner".to_vec(),
        })
        .unwrap();
    assert_eq!(
        recv(&mut client).await,
        ServerMsg::Output {
            offset: 9,
            bytes: b"hello from the owner".to_vec()
        }
    );

    // Pings are answered by the gateway the client is talking to, not the owner.
    send(&mut client, ClientMsg::Ping { nonce: 77 }).await;
    assert_eq!(recv(&mut client).await, ServerMsg::Pong { nonce: 77 });

    // Session-scoped messages are forwarded, in order.
    let size = TermSize {
        rows: 40,
        cols: 120,
    };
    send(&mut client, ClientMsg::Input(b"abc".to_vec())).await;
    send(&mut client, ClientMsg::Resize(size)).await;
    send(&mut client, ClientMsg::Ack { offset: 5 }).await;
    send(&mut client, ClientMsg::TakeoverWriter).await;
    send(&mut client, ClientMsg::Detach).await;
    assert_eq!(
        next_seen(&mut owner).await,
        ClientMsg::Input(b"abc".to_vec())
    );
    assert_eq!(next_seen(&mut owner).await, ClientMsg::Resize(size));
    assert_eq!(next_seen(&mut owner).await, ClientMsg::Ack { offset: 5 });
    assert_eq!(next_seen(&mut owner).await, ClientMsg::TakeoverWriter);
    assert_eq!(next_seen(&mut owner).await, ClientMsg::Detach);
    assert!(
        recv_opt(&mut client).await.is_none(),
        "client connection should close after Detach"
    );
}

#[tokio::test]
async fn losing_the_owner_reports_an_error_and_closes_the_client() {
    let directory = shared_directory();
    let owner = spawn_fake_owner(None).await;
    let (l, addr) = bind().await;
    let cluster = cluster_for(&format!("fake=http://{}", owner.addr));
    serve(l, make_state("node-2", directory.clone(), Some(cluster)));

    let session = SessionId::new_v4();
    lease(&directory, session, "fake").await;
    let mut client = connect(addr, ADMIN_TOKEN).await;
    attach(&mut client, session, AttachMode::Writer).await;
    assert!(matches!(
        recv(&mut client).await,
        ServerMsg::Attached { .. }
    ));

    drop(owner.push); // the owner drops the connection
    match recv(&mut client).await {
        ServerMsg::Error { code, message } => {
            assert_eq!(code, ErrorCode::BackendError);
            assert!(message.contains("Lost the connection"), "{message}");
        }
        other => panic!("expected an error, got {other:?}"),
    }
    assert!(
        recv_opt(&mut client).await.is_none(),
        "client must be disconnected so it reconnects and resumes"
    );
}

// ---------------------------------------------------------------------------------------------
// Failure and security behaviour
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn without_cluster_routing_a_remote_session_keeps_the_original_error() {
    let directory = shared_directory();
    let (l, addr) = bind().await;
    serve(l, make_state("node-2", directory.clone(), None));
    let session = SessionId::new_v4();
    lease(&directory, session, "node-1").await;

    let mut client = connect(addr, ADMIN_TOKEN).await;
    attach(&mut client, session, AttachMode::Writer).await;
    match recv(&mut client).await {
        ServerMsg::Error { code, message } => {
            assert_eq!(code, ErrorCode::SessionNotFound);
            assert!(
                message.contains("hosted on remote node node-1"),
                "{message}"
            );
        }
        other => panic!("expected an error, got {other:?}"),
    }
}

#[tokio::test]
async fn an_owner_without_a_configured_address_is_reported() {
    let directory = shared_directory();
    let (l, addr) = bind().await;
    serve(
        l,
        make_state("node-2", directory.clone(), Some(cluster_for(""))),
    );
    let session = SessionId::new_v4();
    lease(&directory, session, "ghost").await;

    let mut client = connect(addr, ADMIN_TOKEN).await;
    attach(&mut client, session, AttachMode::Writer).await;
    match recv(&mut client).await {
        ServerMsg::Error { code, message } => {
            assert_eq!(code, ErrorCode::BackendError);
            assert!(
                message.contains("no address is configured for node ghost"),
                "{message}"
            );
        }
        other => panic!("expected an error, got {other:?}"),
    }
}

#[tokio::test]
async fn an_unreachable_owner_is_reported_and_the_connection_stays_usable() {
    let directory = shared_directory();
    let (dead, dead_addr) = bind().await;
    drop(dead); // nothing listens here any more
    let (l, addr) = bind().await;
    let cluster = cluster_for(&format!("node-1=http://{dead_addr}"));
    serve(l, make_state("node-2", directory.clone(), Some(cluster)));
    let session = SessionId::new_v4();
    lease(&directory, session, "node-1").await;

    let mut client = connect(addr, ADMIN_TOKEN).await;
    attach(&mut client, session, AttachMode::Writer).await;
    match recv(&mut client).await {
        ServerMsg::Error { code, message } => {
            assert_eq!(code, ErrorCode::BackendError);
            assert!(
                message.contains("could not connect to node node-1"),
                "{message}"
            );
        }
        other => panic!("expected an error, got {other:?}"),
    }
    send(&mut client, ClientMsg::Ping { nonce: 1 }).await;
    assert_eq!(recv(&mut client).await, ServerMsg::Pong { nonce: 1 });
}

#[tokio::test]
async fn an_owner_with_a_different_cluster_secret_rejects_the_route() {
    let directory = shared_directory();
    let (l1, a1) = bind().await;
    let (l2, a2) = bind().await;
    // gateway-1 trusts a different secret than gateway-2 presents.
    let other = Arc::new(
        ClusterConfig::new(
            "a-completely-different-secret".into(),
            parse_peers("").unwrap(),
            None,
        )
        .unwrap(),
    );
    serve(l1, make_state("node-1", directory.clone(), Some(other)));
    serve(
        l2,
        make_state(
            "node-2",
            directory.clone(),
            Some(cluster_for(&format!("node-1=http://{a1}"))),
        ),
    );
    let session = SessionId::new_v4();
    lease(&directory, session, "node-1").await;

    let mut client = connect(a2, ADMIN_TOKEN).await;
    attach(&mut client, session, AttachMode::Writer).await;
    match recv(&mut client).await {
        ServerMsg::Error { code, message } => {
            assert_eq!(code, ErrorCode::BackendError);
            assert!(message.contains("rejected the connection"), "{message}");
            assert!(!message.contains(CLUSTER_TOKEN));
        }
        other => panic!("expected an error, got {other:?}"),
    }
    let _ = a2;
}

#[tokio::test]
async fn a_cluster_connection_cannot_create_sessions_or_be_routed_again() {
    let directory = shared_directory();
    let (l, addr) = bind().await;
    let cluster = cluster_for("node-1=http://127.0.0.1:1");
    serve(l, make_state("node-2", directory.clone(), Some(cluster)));

    let mut peer = connect(addr, CLUSTER_TOKEN).await;
    send(
        &mut peer,
        ClientMsg::Create {
            backend: oxidite_proto::BackendSpec::LocalPty {
                shell: None,
                cwd: None,
            },
            size: TermSize { rows: 24, cols: 80 },
        },
    )
    .await;
    match recv(&mut peer).await {
        ServerMsg::Error { code, .. } => assert_eq!(code, ErrorCode::Unauthorized),
        other => panic!("expected Unauthorized, got {other:?}"),
    }

    // A session leased to a third node is not forwarded a second time (no routing loops).
    let session = SessionId::new_v4();
    lease(&directory, session, "node-1").await;
    attach(&mut peer, session, AttachMode::Writer).await;
    match recv(&mut peer).await {
        ServerMsg::Error { code, message } => {
            assert_eq!(code, ErrorCode::SessionNotFound);
            assert!(message.contains("not hosted on node node-2"), "{message}");
        }
        other => panic!("expected an error, got {other:?}"),
    }
}

#[tokio::test]
async fn the_cluster_secret_is_not_accepted_when_cluster_routing_is_off() {
    let (l, addr) = bind().await;
    serve(l, make_state("node-1", shared_directory(), None));
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    send(
        &mut ws,
        ClientMsg::Hello {
            protocol_version: PROTOCOL_VERSION,
            token: CLUSTER_TOKEN.into(),
        },
    )
    .await;
    match recv(&mut ws).await {
        ServerMsg::Error { code, .. } => assert_eq!(code, ErrorCode::Unauthorized),
        other => panic!("expected Unauthorized, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------------
// TLS between gateways
// ---------------------------------------------------------------------------------------------

#[cfg(unix)]
mod tls {
    use super::*;
    use std::process::Command;

    struct Pki {
        dir: PathBuf,
    }

    impl Drop for Pki {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn openssl(dir: &std::path::Path, args: &[&str]) -> bool {
        Command::new("openssl")
            .args(args)
            .current_dir(dir)
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// A CA plus a `localhost`/`127.0.0.1` leaf signed by it. `None` when openssl is unavailable.
    fn make_pki(name: &str) -> Option<Pki> {
        let dir = std::env::temp_dir().join(format!("oxidite-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).ok()?;
        let pki = Pki { dir: dir.clone() };
        std::fs::write(
            dir.join("ext.cnf"),
            "subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=CA:FALSE\n",
        )
        .ok()?;
        let ok = openssl(
            &dir,
            &[
                "req",
                "-x509",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-nodes",
                "-keyout",
                "ca.key",
                "-out",
                "ca.pem",
                "-days",
                "2",
                "-subj",
                "/CN=oxidite-test-ca",
                "-addext",
                "basicConstraints=critical,CA:TRUE",
                "-addext",
                "keyUsage=critical,keyCertSign,cRLSign",
            ],
        ) && openssl(
            &dir,
            &[
                "req",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-nodes",
                "-keyout",
                "leaf.key",
                "-out",
                "leaf.csr",
                "-subj",
                "/CN=localhost",
            ],
        ) && openssl(
            &dir,
            &[
                "x509",
                "-req",
                "-in",
                "leaf.csr",
                "-CA",
                "ca.pem",
                "-CAkey",
                "ca.key",
                "-CAcreateserial",
                "-out",
                "leaf.pem",
                "-days",
                "2",
                "-extfile",
                "ext.cnf",
            ],
        );
        ok.then_some(pki)
    }

    fn acceptor(pki: &Pki) -> tokio_rustls::TlsAcceptor {
        let config = oxidite_server::tls::load_tls_config_from_pem(
            &pki.dir.join("leaf.pem"),
            &pki.dir.join("leaf.key"),
        )
        .unwrap();
        tokio_rustls::TlsAcceptor::from(config)
    }

    fn cluster_with_ca(peers: &str, ca: &std::path::Path) -> Arc<ClusterConfig> {
        Arc::new(
            ClusterConfig::new(CLUSTER_TOKEN.into(), parse_peers(peers).unwrap(), Some(ca))
                .unwrap(),
        )
    }

    #[tokio::test]
    async fn an_https_peer_is_verified_against_the_configured_ca() {
        let Some(pki) = make_pki("cluster-trusted") else {
            eprintln!("skipping: openssl is not available");
            return;
        };
        let directory = shared_directory();
        let mut owner = spawn_fake_owner(Some(acceptor(&pki))).await;
        let port = owner.addr.port();
        let (l, addr) = bind().await;
        let cluster = cluster_with_ca(
            &format!("fake=https://localhost:{port}"),
            &pki.dir.join("ca.pem"),
        );
        serve(l, make_state("node-2", directory.clone(), Some(cluster)));

        let session = SessionId::new_v4();
        lease(&directory, session, "fake").await;
        let mut client = connect(addr, ADMIN_TOKEN).await;
        attach(&mut client, session, AttachMode::Writer).await;
        assert!(matches!(
            recv(&mut client).await,
            ServerMsg::Attached { .. }
        ));
        assert!(matches!(
            next_seen(&mut owner).await,
            ClientMsg::Hello { .. }
        ));
    }

    #[tokio::test]
    async fn an_https_peer_with_an_untrusted_certificate_is_refused() {
        let (Some(server_pki), Some(other_pki)) =
            (make_pki("cluster-server"), make_pki("cluster-other"))
        else {
            eprintln!("skipping: openssl is not available");
            return;
        };
        let directory = shared_directory();
        let owner = spawn_fake_owner(Some(acceptor(&server_pki))).await;
        let port = owner.addr.port();
        let (l, addr) = bind().await;
        // The gateway trusts a different CA than the one that signed the owner's certificate.
        let cluster = cluster_with_ca(
            &format!("fake=https://localhost:{port}"),
            &other_pki.dir.join("ca.pem"),
        );
        serve(l, make_state("node-2", directory.clone(), Some(cluster)));

        let session = SessionId::new_v4();
        lease(&directory, session, "fake").await;
        let mut client = connect(addr, ADMIN_TOKEN).await;
        attach(&mut client, session, AttachMode::Writer).await;
        match recv(&mut client).await {
            ServerMsg::Error { code, message } => {
                assert_eq!(code, ErrorCode::BackendError);
                assert!(message.contains("TLS handshake failed"), "{message}");
            }
            other => panic!("expected an error, got {other:?}"),
        }
    }
}
