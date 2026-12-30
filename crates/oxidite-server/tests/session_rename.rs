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

async fn http_json(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    auth: Option<&str>,
    body: Option<serde_json::Value>,
) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let auth_hdr = auth
        .map(|tok| format!("Authorization: Bearer {tok}\r\n"))
        .unwrap_or_default();
    let payload = body.map(|b| b.to_string()).unwrap_or_default();
    let ct = if payload.is_empty() {
        String::new()
    } else {
        "Content-Type: application/json\r\n".to_string()
    };
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\n{auth_hdr}{ct}Content-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let raw = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(500);
    // Axum may chunk the body; the JSON starts at the first '{' or '['.
    let start = body.find(['{', '[']).unwrap_or(body.len());
    let end = body.rfind(['}', ']']).map_or(body.len(), |i| i + 1);
    (status, body[start..end.max(start)].to_string())
}

async fn rename(
    addr: std::net::SocketAddr,
    path: &str,
    tok: Option<&str>,
    label: &str,
) -> (u16, String) {
    http_json(
        addr,
        "PATCH",
        path,
        tok,
        Some(serde_json::json!({ "label": label })),
    )
    .await
}

async fn session_label(addr: std::net::SocketAddr, tok: &str, sid: &str) -> serde_json::Value {
    let (status, body) = http_json(addr, "GET", "/api/v1/sessions", Some(tok), None).await;
    assert_eq!(status, 200, "list failed: {body}");
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    let list = parsed
        .as_array()
        .cloned()
        .or_else(|| parsed["items"].as_array().cloned())
        .unwrap_or_else(|| panic!("unexpected list shape: {body}"));
    list.into_iter()
        .find(|s| s["id"] == sid)
        .unwrap_or_else(|| panic!("session {sid} not listed: {body}"))
}

#[tokio::test]
async fn patch_session_renames_for_every_client_with_owner_auth_and_sanitizing() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let admin_token = "admin-rename-secret-123".to_string();
    let auth = oxidite_server::auth::UserStore::new();
    let alice_pw = uuid::Uuid::new_v4().to_string();
    let bob_pw = uuid::Uuid::new_v4().to_string();
    auth.create_user("alice", &alice_pw, UserRole::User)
        .unwrap();
    auth.create_user("bob", &bob_pw, UserRole::User).unwrap();
    let alice_tok = auth
        .login("alice", &alice_pw, Duration::from_secs(3600))
        .unwrap()
        .token;
    let bob_tok = auth
        .login("bob", &bob_pw, Duration::from_secs(3600))
        .unwrap()
        .token;

    let state = AppState {
        manager: SessionManager::new(),
        token: admin_token.clone(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: oxidite_server::security::SecurityConfig::default(),
        auth,
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: oxidite_server::security::RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-rename-1".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };
    let manager = state.manager.clone();
    tokio::spawn(async move {
        axum::serve(listener, create_app(state)).await.unwrap();
    });

    // Alice creates and attaches a real session.
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
        .await
        .unwrap();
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
    let created = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let sid = match unpack_server_msg(&created.into_data()).unwrap() {
        ServerMsg::Created { session } => session,
        other => panic!("expected Created, got {other:?}"),
    };
    ws.send(Message::Binary(
        pack_client_msg(&ClientMsg::Attach {
            session: sid,
            last_offset: None,
            mode: AttachMode::Writer,
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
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

    let sid_str = sid.to_string();
    let path = format!("/api/v1/sessions/{sid_str}");
    let default_label = format!("session-{}", &sid_str[..8]);

    // Authentication and ownership are enforced; failed attempts change nothing.
    assert_eq!(rename(addr, &path, None, "nope").await.0, 401);
    assert_eq!(rename(addr, &path, Some(&bob_tok), "nope").await.0, 403);
    let before = session_label(addr, &alice_tok, &sid_str).await;
    assert_eq!(before["label"], default_label.as_str());
    assert!(before.get("custom_label").is_none());

    // Owner rename: control characters are stripped and whitespace collapsed.
    let (status, body) = rename(
        addr,
        &path,
        Some(&alice_tok),
        "  Build\u{1b}[31m \n  server\u{7} ",
    )
    .await;
    assert_eq!(status, 200, "body: {body}");
    let resp: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(resp["label"], "Build[31m server");
    assert_eq!(resp["custom_label"], true);

    // Every client listing (the same endpoint serves laptop, phone PWA and desktop console).
    for list_path in ["/api/v1/sessions", "/api/sessions"] {
        let (status, body) = http_json(addr, "GET", list_path, Some(&alice_tok), None).await;
        assert_eq!(status, 200);
        assert!(body.contains("Build[31m server"), "{list_path}: {body}");
    }
    let listed = session_label(addr, &alice_tok, &sid_str).await;
    assert_eq!(listed["label"], "Build[31m server");
    assert_eq!(listed["custom_label"], true);
    assert_eq!(manager.get_label(sid).as_deref(), Some("Build[31m server"));

    // Over-long labels are truncated to 64 characters; absurd payloads are rejected outright.
    let (status, body) = rename(addr, &path, Some(&alice_tok), &"é".repeat(200)).await;
    assert_eq!(status, 200);
    let resp: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(resp["label"].as_str().unwrap().chars().count(), 64);
    assert_eq!(
        rename(addr, &path, Some(&alice_tok), &"x".repeat(5000))
            .await
            .0,
        400
    );

    // Admin can rename; a blank label restores the default name.
    let (status, _) = rename(addr, &path, Some(&admin_token), "admin pick").await;
    assert_eq!(status, 200);
    let (status, body) = rename(addr, &path, Some(&alice_tok), " \n\u{1b} ").await;
    assert_eq!(status, 200);
    let resp: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(resp["label"], default_label.as_str());
    assert_eq!(resp["custom_label"], false);
    let after = session_label(addr, &alice_tok, &sid_str).await;
    assert_eq!(after["label"], default_label.as_str());
    assert!(after.get("custom_label").is_none());

    // Unknown sessions and malformed ids.
    let ghost = format!("/api/v1/sessions/{}", uuid::Uuid::new_v4());
    let (status, _) = http_json(
        addr,
        "PATCH",
        &ghost,
        Some(&admin_token),
        Some(serde_json::json!({ "label": "x" })),
    )
    .await;
    assert_eq!(status, 404);
    let (status, _) = http_json(
        addr,
        "PATCH",
        "/api/v1/sessions/not-a-uuid",
        Some(&admin_token),
        Some(serde_json::json!({ "label": "x" })),
    )
    .await;
    assert_eq!(status, 400);

    // Killing the session drops its label.
    rename(addr, &path, Some(&alice_tok), "bye").await;
    let (status, _) = http_json(addr, "DELETE", &path, Some(&alice_tok), None).await;
    assert_eq!(status, 204);
    assert_eq!(manager.get_label(sid), None);
}
