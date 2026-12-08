#![allow(clippy::useless_conversion, clippy::field_reassign_with_default)]

use futures_util::{SinkExt, StreamExt};
use oxidite_proto::{
    AttachMode, BackendSpec, ClientMsg, PROTOCOL_VERSION, ServerMsg, TermSize, pack_client_msg,
    unpack_server_msg,
};
use oxidite_server::auth::UserRole;
use oxidite_server::{AppState, create_app};
use oxidite_session::manager::SessionManager;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;

async fn http_request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    auth: Option<&str>,
) -> (u16, String, String) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let auth_hdr = match auth {
        Some(tok) => format!("Authorization: Bearer {tok}\r\n"),
        None => String::new(),
    };
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\n{auth_hdr}Content-Length: 0\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await.unwrap();

    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let raw = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
    let status_code = head
        .lines()
        .next()
        .and_then(|line| {
            let mut parts = line.split_whitespace();
            parts.next();
            parts.next()?.parse::<u16>().ok()
        })
        .unwrap_or(500);

    (status_code, head.to_ascii_lowercase(), body.to_string())
}

#[tokio::test]
async fn console_html_nodes_and_session_suspend_kill_endpoints() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let admin_token = "admin-console-secret-123".to_string();
    let auth = oxidite_server::auth::UserStore::new();
    auth.create_user("alice", "alice-secret-pw", UserRole::User)
        .unwrap();
    auth.create_user("bob", "bob-secret-pw", UserRole::User)
        .unwrap();
    let alice_tok = auth
        .login("alice", "alice-secret-pw", Duration::from_secs(3600))
        .unwrap()
        .token;
    let bob_tok = auth
        .login("bob", "bob-secret-pw", Duration::from_secs(3600))
        .unwrap()
        .token;

    let directory = std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new());
    let state = AppState {
        manager: SessionManager::new(),
        token: admin_token.clone(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: oxidite_server::security::SecurityConfig::default(),
        auth,
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: oxidite_server::security::RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-console-1".into(),
        directory: directory.clone(),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };

    tokio::spawn(async move {
        axum::serve(listener, create_app(state)).await.unwrap();
    });

    // 1. GET /console serves embedded console.html with no-cache
    let (status, headers, body) = http_request(addr, "GET", "/console", None).await;
    assert_eq!(status, 200);
    assert!(headers.contains("cache-control: no-cache"));
    assert!(body.contains("Oxidite Console"));

    // 2. GET /api/nodes enforces auth and returns self node info
    let (status, _, _) = http_request(addr, "GET", "/api/nodes", None).await;
    assert_eq!(status, 401);

    let (status, _, body) = http_request(addr, "GET", "/api/nodes", Some(&alice_tok)).await;
    assert_eq!(status, 200);
    let nodes: serde_json::Value = serde_json::from_str(&body).unwrap();
    let arr = nodes.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["node_id"], "node-console-1");
    assert_eq!(arr[0]["healthy"], true);
    assert_eq!(arr[0]["is_self"], true);

    // 3. Create + attach a real session as alice over WS
    let ws_url = format!("ws://{addr}/ws");
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    ws.send(Message::Binary(
        pack_client_msg(&ClientMsg::Hello {
            protocol_version: PROTOCOL_VERSION,
            token: alice_tok.clone(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let _welcome = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();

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
    let created_frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let session_id = match unpack_server_msg(&created_frame.into_data()).unwrap() {
        ServerMsg::Created { session } => session,
        other => panic!("expected Created, got {other:?}"),
    };

    ws.send(Message::Binary(
        pack_client_msg(&ClientMsg::Attach {
            session: session_id,
            last_offset: None,
            mode: AttachMode::Writer,
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    // Wait for Attached confirmation before calling REST suspend/kill
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if frame.is_binary()
            && matches!(
                unpack_server_msg(&frame.into_data()),
                Ok(ServerMsg::Attached { .. })
            )
        {
            break;
        }
    }

    // 4. Unauthorized and non-owner access to suspend/kill must be rejected
    let suspend_path = format!("/api/sessions/{session_id}/suspend");
    let session_path = format!("/api/sessions/{session_id}");
    assert_eq!(http_request(addr, "POST", &suspend_path, None).await.0, 401);
    assert_eq!(
        http_request(addr, "POST", &suspend_path, Some(&bob_tok))
            .await
            .0,
        403
    );
    assert_eq!(
        http_request(addr, "DELETE", &session_path, Some(&bob_tok))
            .await
            .0,
        403
    );

    // 5. Owner can suspend then kill the session
    assert_eq!(
        http_request(addr, "POST", &suspend_path, Some(&alice_tok))
            .await
            .0,
        204
    );
    assert_eq!(
        http_request(addr, "DELETE", &session_path, Some(&alice_tok))
            .await
            .0,
        204
    );
    assert_eq!(
        http_request(addr, "DELETE", &session_path, Some(&alice_tok))
            .await
            .0,
        403
    );
    // Verify directory lease was actually released with real fencing token (not hardcoded 0)
    assert!(
        oxidite_directory::SessionDirectory::lookup(directory.as_ref(), session_id)
            .await
            .unwrap()
            .is_none(),
        "DELETE /api/sessions/:id must release the session directory lease"
    );
}
