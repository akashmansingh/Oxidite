#![allow(clippy::useless_conversion, clippy::field_reassign_with_default)]

//! `/api/v1/overview` and the live `connected` flag on `/api/v1/devices`.

use futures_util::{SinkExt, StreamExt};
use oxidite_directory::InMemoryDirectory;
use oxidite_proto::{
    BackendSpec, ClientMsg, PROTOCOL_VERSION, ServerMsg, TermSize, pack_client_msg,
    unpack_server_msg,
};
use oxidite_server::auth::{UserRole, UserStore};
use oxidite_server::devices::DeviceStore;
use oxidite_server::security::{RateLimiter, SecurityConfig};
use oxidite_server::share::ShareStore;
use oxidite_server::{AppState, create_app};
use oxidite_session::manager::SessionManager;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

async fn get_json(
    addr: std::net::SocketAddr,
    path: &str,
    token: Option<&str>,
) -> (u16, serde_json::Value) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let auth = token
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n{auth}Connection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let raw = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(500);
    // axum may answer with chunked encoding; take the JSON object/array span.
    let start = body.find(['{', '[']).unwrap_or(0);
    let end = body.rfind(['}', ']']).map_or(body.len(), |i| i + 1);
    let json = serde_json::from_str(&body[start..end]).unwrap_or(serde_json::Value::Null);
    (status, json)
}

async fn ws_hello(
    addr: std::net::SocketAddr,
    token: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>> {
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    ws.send(Message::Binary(
        pack_client_msg(&ClientMsg::Hello {
            protocol_version: PROTOCOL_VERSION,
            token: token.to_string(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(
        unpack_server_msg(&frame.into_data()).unwrap(),
        ServerMsg::Welcome { .. }
    ));
    ws
}

#[tokio::test]
async fn overview_reports_exact_counts_and_devices_report_live_connection() {
    let auth = UserStore::new();
    let alice_pw = uuid::Uuid::new_v4().to_string();
    let bob_pw = uuid::Uuid::new_v4().to_string();
    let alice_user = auth
        .create_user("alice", &alice_pw, UserRole::User)
        .unwrap();
    auth.create_user("bob", &bob_pw, UserRole::User).unwrap();
    let alice = auth
        .login("alice", &alice_pw, Duration::from_secs(3600))
        .unwrap()
        .token;
    let bob = auth
        .login("bob", &bob_pw, Duration::from_secs(3600))
        .unwrap()
        .token;

    let devices = DeviceStore::open_in_memory().await.unwrap();
    let mut enrolled = Vec::new();
    for label in ["Phone", "Laptop", "Old tablet"] {
        let grant = devices
            .issue_enrollment_grant(&alice_user.id, Duration::from_secs(300))
            .await
            .unwrap();
        enrolled.push(devices.enroll(&grant, label).await.unwrap());
    }
    let (phone, tablet) = (&enrolled[0], &enrolled[2]);
    devices
        .revoke(&alice_user.id, tablet.device_id)
        .await
        .unwrap();

    let state = AppState {
        manager: SessionManager::new(),
        token: "bootstrap-secret-123".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: SecurityConfig::default(),
        auth,
        shares: ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-overview-1".into(),
        directory: Arc::new(InMemoryDirectory::new()),
        devices,
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, create_app(state)).await.unwrap();
    });

    // Auth is mandatory.
    assert_eq!(get_json(addr, "/api/v1/overview", None).await.0, 401);

    // Nothing connected yet: exact zeroes, one healthy node, revoked device counted separately.
    let (status, o) = get_json(addr, "/api/v1/overview", Some(&alice)).await;
    assert_eq!(status, 200);
    assert_eq!(o["node_id"], "node-overview-1");
    assert_eq!(o["sessions"]["total"], 0);
    assert_eq!(o["sessions"]["running"], 0);
    assert_eq!(o["devices"]["total"], 2);
    assert_eq!(o["devices"]["connected"], 0);
    assert_eq!(o["devices"]["revoked"], 1);
    assert_eq!(o["nodes"]["total"], 1);
    assert_eq!(o["nodes"]["healthy"], 1);

    // The device list reports no live connection, with the legacy fields intact.
    let (_, list) = get_json(addr, "/api/v1/devices", Some(&alice)).await;
    let rows = list.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|d| d["connected"] == false));
    assert!(
        rows.iter()
            .all(|d| d["device_id"].is_string() && d["label"].is_string())
    );

    // Phone connects over WebSocket and creates a session.
    let mut ws = ws_hello(addr, &phone.token).await;
    ws.send(Message::Binary(
        pack_client_msg(&ClientMsg::Create {
            backend: BackendSpec::LocalPty {
                shell: None,
                cwd: None,
            },
            size: TermSize { rows: 24, cols: 80 },
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let created = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(
        unpack_server_msg(&created.into_data()).unwrap(),
        ServerMsg::Created { .. }
    ));

    let (_, list) = get_json(addr, "/api/v1/devices", Some(&alice)).await;
    for d in list.as_array().unwrap() {
        let is_phone = d["device_id"] == phone.device_id.to_string();
        assert_eq!(d["connected"], is_phone, "only the phone holds a socket");
    }

    let (_, o) = get_json(addr, "/api/v1/overview", Some(&alice)).await;
    assert_eq!(o["devices"]["connected"], 1);
    assert_eq!(o["devices"]["total"], 2);
    assert_eq!(o["sessions"]["total"], 1);
    assert_eq!(o["sessions"]["running"], 1);
    assert_eq!(o["sessions"]["detached"], 0);

    // Another user sees neither alice's devices nor her session.
    let (status, o) = get_json(addr, "/api/v1/overview", Some(&bob)).await;
    assert_eq!(status, 200);
    assert_eq!(o["devices"]["total"], 0);
    assert_eq!(o["devices"]["connected"], 0);
    assert_eq!(o["sessions"]["total"], 0);

    // Closing the socket drops the live connection.
    ws.close(None).await.unwrap();
    drop(ws);
    let mut connected = 1;
    for _ in 0..40 {
        let (_, o) = get_json(addr, "/api/v1/overview", Some(&alice)).await;
        connected = o["devices"]["connected"].as_u64().unwrap();
        if connected == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        connected, 0,
        "disconnected device must stop reporting connected"
    );
}
