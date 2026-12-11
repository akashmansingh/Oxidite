#![allow(clippy::useless_conversion, clippy::field_reassign_with_default)]

use oxidite_server::devices::{DeviceAuthError, DeviceStore};
use std::time::Duration;
use uuid::Uuid;

#[tokio::test]
async fn test_device_enrollment_and_authentication() {
    let store = DeviceStore::open_in_memory().await.unwrap();

    // 1. Issue an enrollment grant for user "alice"
    let grant = store
        .issue_enrollment_grant("alice", Duration::from_secs(300))
        .await
        .unwrap();

    // 2. Enroll device using the grant
    let enrolled = store.enroll(&grant, "Alice Laptop").await.unwrap();
    assert_eq!(enrolled.user_id, "alice");
    assert_eq!(enrolled.label, "Alice Laptop");
    assert!(enrolled.token.starts_with("od1."));

    let parts: Vec<&str> = enrolled.token.split('.').collect();
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0], "od1");
    let parsed_id = Uuid::parse_str(parts[1]).unwrap();
    assert_eq!(parsed_id, enrolled.device_id);
    assert!(parts[2].len() >= 32); // high entropy secret

    // 3. Authenticate with the token
    let principal = store.authenticate(&enrolled.token).await.unwrap();
    assert_eq!(principal.user_id, "alice");
    assert_eq!(principal.device_id, enrolled.device_id);

    // 4. Grant is single-use: enrolling again with same grant must fail
    let err = store.enroll(&grant, "Alice Phone").await.unwrap_err();
    assert!(matches!(err, DeviceAuthError::InvalidGrant));
}

#[tokio::test]
async fn test_generic_malformed_token_rejection() {
    let store = DeviceStore::open_in_memory().await.unwrap();

    let malformed_tokens = [
        "",
        "token",
        "od1",
        "od1.",
        "od1.not-a-uuid.secret",
        "od1.00000000-0000-0000-0000-000000000000",
        "od1.00000000-0000-0000-0000-000000000000.short",
        "bearer-static-token",
        "your-custom-token",
        "oxidite-secret",
    ];

    for bad in malformed_tokens {
        let res = store.authenticate(bad).await;
        assert!(
            matches!(res, Err(DeviceAuthError::Unauthorized)),
            "Token {bad:?} should fail with Unauthorized, got {res:?}"
        );
    }
}

#[tokio::test]
async fn test_owner_isolation_and_device_listing() {
    let store = DeviceStore::open_in_memory().await.unwrap();

    // Alice enrolls two devices
    let g1 = store
        .issue_enrollment_grant("alice", Duration::from_secs(300))
        .await
        .unwrap();
    let d_a1 = store.enroll(&g1, "Laptop").await.unwrap();

    let g2 = store
        .issue_enrollment_grant("alice", Duration::from_secs(300))
        .await
        .unwrap();
    let d_a2 = store.enroll(&g2, "Phone").await.unwrap();

    // Bob enrolls one device
    let g3 = store
        .issue_enrollment_grant("bob", Duration::from_secs(300))
        .await
        .unwrap();
    let d_b1 = store.enroll(&g3, "Workstation").await.unwrap();

    // Alice lists only her devices
    let alice_devices = store.list_for_user("alice").await.unwrap();
    assert_eq!(alice_devices.len(), 2);
    let alice_ids: Vec<Uuid> = alice_devices.iter().map(|d| d.device_id).collect();
    assert!(alice_ids.contains(&d_a1.device_id));
    assert!(alice_ids.contains(&d_a2.device_id));
    assert!(!alice_ids.contains(&d_b1.device_id));

    // Bob lists only his devices
    let bob_devices = store.list_for_user("bob").await.unwrap();
    assert_eq!(bob_devices.len(), 1);
    assert_eq!(bob_devices[0].device_id, d_b1.device_id);

    // Alice attempting to revoke Bob's device must fail and not revoke Bob's device
    let revoke_err = store.revoke("alice", d_b1.device_id).await.unwrap_err();
    assert!(matches!(
        revoke_err,
        DeviceAuthError::Unauthorized | DeviceAuthError::NotFound
    ));

    // Bob's device is still valid
    let principal = store.authenticate(&d_b1.token).await.unwrap();
    assert_eq!(principal.user_id, "bob");
}

#[tokio::test]
async fn test_device_revocation_invalidates_auth() {
    let store = DeviceStore::open_in_memory().await.unwrap();

    let g1 = store
        .issue_enrollment_grant("alice", Duration::from_secs(300))
        .await
        .unwrap();
    let dev1 = store.enroll(&g1, "Device 1").await.unwrap();

    let g2 = store
        .issue_enrollment_grant("alice", Duration::from_secs(300))
        .await
        .unwrap();
    let dev2 = store.enroll(&g2, "Device 2").await.unwrap();

    // Revoke device 1
    store.revoke("alice", dev1.device_id).await.unwrap();

    // Device 1 fails authentication
    let auth1 = store.authenticate(&dev1.token).await;
    assert!(matches!(auth1, Err(DeviceAuthError::Unauthorized)));

    // Device 2 still succeeds
    let auth2 = store.authenticate(&dev2.token).await.unwrap();
    assert_eq!(auth2.device_id, dev2.device_id);
}

#[tokio::test]
async fn test_raw_secrets_never_stored_in_database() {
    let store = DeviceStore::open_in_memory().await.unwrap();

    let grant = store
        .issue_enrollment_grant("alice", Duration::from_secs(300))
        .await
        .unwrap();
    let dev = store.enroll(&grant, "SecretCheck").await.unwrap();

    let raw_secret = dev.token.split('.').nth(2).unwrap();

    // Directly query database to confirm secret is stored as Argon2id hash, not plaintext
    let hashes = store.debug_get_all_hashes_for_test().await.unwrap();
    assert_eq!(hashes.len(), 1);
    let stored_hash = &hashes[0];
    assert!(stored_hash.starts_with("$argon2id$"));
    assert!(!stored_hash.contains(raw_secret));
}

#[tokio::test]
async fn test_device_api_endpoints_and_websocket_auth() {
    use futures_util::{SinkExt, StreamExt};
    use oxidite_directory::InMemoryDirectory;
    use oxidite_proto::{
        ClientMsg, ErrorCode, PROTOCOL_VERSION, ServerMsg, pack_client_msg, unpack_server_msg,
    };
    use oxidite_server::auth::UserStore;
    use oxidite_server::security::{RateLimiter, SecurityConfig};
    use oxidite_server::share::ShareStore;
    use oxidite_server::{AppState, create_app};
    use oxidite_session::manager::SessionManager;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::Message;

    let store = DeviceStore::open_in_memory().await.unwrap();
    let bootstrap_token = "bootstrap-admin-token-12345".to_string();
    store
        .register_bootstrap_grant(&bootstrap_token, "admin")
        .await;

    let state = AppState {
        manager: SessionManager::new(),
        token: bootstrap_token.clone(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: SecurityConfig::default(),
        auth: UserStore::new(),
        shares: ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-dev-auth".into(),
        directory: Arc::new(InMemoryDirectory::new()),
        devices: store.clone(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let app = create_app(state);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // Helper for HTTP requests
    let http_post = |path: &'static str, body: String, auth: Option<String>| async move {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let mut req = format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
        if let Some(token) = auth {
            req.push_str(&format!("Authorization: Bearer {token}\r\n"));
        }
        req.push_str("\r\n");
        req.push_str(&body);
        stream.write_all(req.as_bytes()).await.unwrap();

        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        let resp = String::from_utf8_lossy(&buf).to_string();
        let status = resp
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1)?.parse::<u16>().ok())
            .unwrap_or(500);
        let resp_body = resp.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
        (status, resp_body)
    };

    // 1. Enroll using bootstrap grant
    let enroll_body = format!(r#"{{"grant":"{bootstrap_token}","label":"Admin Workstation"}}"#);
    let (status, body) = http_post("/api/devices/enroll", enroll_body, None).await;
    assert_eq!(status, 200);
    assert!(body.contains("od1."));

    let enroll_json: serde_json::Value = serde_json::from_str(&body).unwrap();
    let device_token = enroll_json["token"].as_str().unwrap().to_string();
    let device_id = enroll_json["device_id"].as_str().unwrap().to_string();

    // 2. Connect via WebSocket using the device token
    let ws_url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&ws_url).await.unwrap();

    let hello = pack_client_msg(&ClientMsg::Hello {
        protocol_version: PROTOCOL_VERSION,
        token: device_token.clone(),
    })
    .unwrap();
    ws.send(Message::Binary(hello)).await.unwrap();

    let msg = ws.next().await.unwrap().unwrap();
    if let Message::Binary(bin) = msg {
        let server_msg = unpack_server_msg(&bin).unwrap();
        assert!(matches!(server_msg, ServerMsg::Welcome { .. }));
    } else {
        panic!("Expected Welcome message");
    }
    let _ = ws.close(None).await;

    // 3. Static dev token bypass rejection test: "your-custom-token" must fail
    let (mut bad_ws, _) = connect_async(&ws_url).await.unwrap();
    let bad_hello = pack_client_msg(&ClientMsg::Hello {
        protocol_version: PROTOCOL_VERSION,
        token: "your-custom-token".to_string(),
    })
    .unwrap();
    bad_ws.send(Message::Binary(bad_hello)).await.unwrap();

    let bad_msg = bad_ws.next().await.unwrap().unwrap();
    if let Message::Binary(bin) = bad_msg {
        let server_msg = unpack_server_msg(&bin).unwrap();
        assert!(
            matches!(
                server_msg,
                ServerMsg::Error {
                    code: ErrorCode::Unauthorized,
                    ..
                }
            ),
            "Expected Unauthorized error for dev token bypass"
        );
    } else {
        panic!("Expected error message for dev token bypass");
    }

    // 4. Revoke the device
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "DELETE /api/devices/{device_id} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nAuthorization: Bearer {device_token}\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let resp = String::from_utf8_lossy(&buf).to_string();
    let status = resp
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1)?.parse::<u16>().ok())
        .unwrap_or(500);
    assert_eq!(status, 204);

    // 5. Subsequent WebSocket connection with revoked device token must fail
    let (mut revoked_ws, _) = connect_async(&ws_url).await.unwrap();
    let revoked_hello = pack_client_msg(&ClientMsg::Hello {
        protocol_version: PROTOCOL_VERSION,
        token: device_token,
    })
    .unwrap();
    revoked_ws
        .send(Message::Binary(revoked_hello))
        .await
        .unwrap();

    let revoked_msg = revoked_ws.next().await.unwrap().unwrap();
    if let Message::Binary(bin) = revoked_msg {
        let server_msg = unpack_server_msg(&bin).unwrap();
        assert!(matches!(
            server_msg,
            ServerMsg::Error {
                code: ErrorCode::Unauthorized,
                ..
            }
        ));
    } else {
        panic!("Expected Unauthorized error for revoked device");
    }
}

#[tokio::test]
async fn test_device_rename_owner_isolation_and_loopback_device_hint() {
    use oxidite_directory::InMemoryDirectory;
    use oxidite_server::{
        AppState,
        auth::UserStore,
        create_app,
        security::{RateLimiter, SecurityConfig},
        share::ShareStore,
    };
    use oxidite_session::manager::SessionManager;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let store = DeviceStore::open_in_memory().await.unwrap();
    let g_alice = store
        .issue_enrollment_grant("alice", Duration::from_secs(300))
        .await
        .unwrap();
    let alice = store.enroll(&g_alice, "  Old Name  ").await.unwrap();
    assert_eq!(alice.label, "OldName");

    let g_bob = store
        .issue_enrollment_grant("bob", Duration::from_secs(300))
        .await
        .unwrap();
    let bob = store.enroll(&g_bob, "Bob Phone").await.unwrap();

    // Bob cannot rename Alice's device
    assert!(
        store
            .rename("bob", alice.device_id, "Hijacked")
            .await
            .is_err()
    );

    // Alice can rename her own device
    let renamed = store
        .rename("alice", alice.device_id, "LAPTOP-ALT05MS")
        .await
        .unwrap();
    assert_eq!(renamed, "LAPTOP-ALT05MS");
    let listed = store.list_for_user("alice").await.unwrap();
    assert_eq!(listed[0].label, "LAPTOP-ALT05MS");

    // HTTP test for PATCH /api/devices/:id and loopback-only GET /api/runtime/device-hint
    let state = AppState {
        manager: SessionManager::new(),
        token: "admin-secret".into(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: SecurityConfig::default(),
        auth: UserStore::new(),
        shares: ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-dev-rename".into(),
        directory: Arc::new(InMemoryDirectory::new()),
        devices: store,
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            create_app(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    // 1. PATCH /api/devices/:id succeeds for owner and rejects Bob
    let body = serde_json::json!({ "label": "Redmi 14 5G" }).to_string();
    let mut s_ok = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req_ok = format!(
        "PATCH /api/devices/{} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        alice.device_id,
        alice.token,
        body.len(),
        body
    );
    s_ok.write_all(req_ok.as_bytes()).await.unwrap();
    let mut raw_ok = String::new();
    s_ok.read_to_string(&mut raw_ok).await.unwrap();
    assert!(
        raw_ok.starts_with("HTTP/1.1 200"),
        "expected 200 OK: {raw_ok}"
    );
    assert!(raw_ok.contains("Redmi 14 5G"));

    let mut s_bob = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req_bob = format!(
        "PATCH /api/devices/{} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        alice.device_id,
        bob.token,
        body.len(),
        body
    );
    s_bob.write_all(req_bob.as_bytes()).await.unwrap();
    let mut raw_bob = String::new();
    s_bob.read_to_string(&mut raw_bob).await.unwrap();
    assert!(
        raw_bob.starts_with("HTTP/1.1 401"),
        "expected 401 for non-owner rename: {raw_bob}"
    );

    // 2. GET /api/runtime/device-hint hides hostname when X-Forwarded-For / Tailscale proxy header is present
    let mut s_proxied = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req_proxied = format!(
        "GET /api/runtime/device-hint HTTP/1.1\r\nHost: {addr}\r\nX-Forwarded-For: 100.64.0.9\r\nConnection: close\r\n\r\n"
    );
    s_proxied.write_all(req_proxied.as_bytes()).await.unwrap();
    let mut raw_proxied = String::new();
    s_proxied.read_to_string(&mut raw_proxied).await.unwrap();
    assert!(
        raw_proxied.contains(r#""hostname":null"#),
        "proxied request must not leak hostname: {raw_proxied}"
    );
}

#[tokio::test]
async fn test_enroll_with_replace_prevents_duplicate_devices_and_open_console_blocks_proxy() {
    use oxidite_directory::InMemoryDirectory;
    use oxidite_server::{
        AppState,
        auth::UserStore,
        create_app,
        security::{RateLimiter, SecurityConfig},
        share::ShareStore,
    };
    use oxidite_session::manager::SessionManager;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let store = DeviceStore::open_in_memory().await.unwrap();
    let g1 = store
        .issue_enrollment_grant("admin", Duration::from_secs(300))
        .await
        .unwrap();
    let first = store.enroll(&g1, "LAPTOP-A107HDC").await.unwrap();
    assert_eq!(store.list_for_user("admin").await.unwrap().len(), 1);

    // Re-enrolling same browser with replace_device_id atomically revokes the old entry -> no duplicates!
    let g2 = store
        .issue_enrollment_grant("admin", Duration::from_secs(300))
        .await
        .unwrap();
    let second = store
        .enroll_with_replace(&g2, "LAPTOP-A107HDC", Some(first.device_id))
        .await
        .unwrap();
    let active = store.list_for_user("admin").await.unwrap();
    assert_eq!(
        active.len(),
        1,
        "re-pair must not leave duplicate device entries"
    );
    assert_eq!(active[0].device_id, second.device_id);
    assert!(store.is_revoked(first.device_id).await.unwrap());

    // Cross-user safety: Bob passing Alice's device_id as replace_device_id MUST NOT revoke Alice's device!
    let g_bob = store
        .issue_enrollment_grant("bob", Duration::from_secs(300))
        .await
        .unwrap();
    let _bob = store
        .enroll_with_replace(&g_bob, "Bob PC", Some(second.device_id))
        .await
        .unwrap();
    assert!(
        !store.is_revoked(second.device_id).await.unwrap(),
        "another user must never be able to revoke admin's device via replace_device_id"
    );

    // Verify POST /api/v1/runtime/open-console rejects proxied (Tailscale/LAN) requests with 403
    let state = AppState {
        manager: SessionManager::new(),
        token: "admin-secret".into(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: SecurityConfig::default(),
        auth: UserStore::new(),
        shares: ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-console-launch".into(),
        directory: Arc::new(InMemoryDirectory::new()),
        devices: store,
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            create_app(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "POST /api/v1/runtime/open-console HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nX-Forwarded-For: 100.64.0.12\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        second.token
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut raw = String::new();
    s.read_to_string(&mut raw).await.unwrap();
    assert!(
        raw.starts_with("HTTP/1.1 403"),
        "proxied open-console must return 403 Forbidden: {raw}"
    );
}

#[tokio::test]
async fn test_tracked_grant_lifecycle_consume_revoke_and_cross_user_isolation() {
    use oxidite_directory::InMemoryDirectory;
    use oxidite_server::{
        AppState,
        auth::UserStore,
        create_app,
        security::{RateLimiter, SecurityConfig},
        share::ShareStore,
    };
    use oxidite_session::manager::SessionManager;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let store = DeviceStore::open_in_memory().await.unwrap();
    let g_bob_init = store
        .issue_enrollment_grant("bob", Duration::from_secs(600))
        .await
        .unwrap();
    let bob = store.enroll(&g_bob_init, "Bob Laptop").await.unwrap();

    let state = AppState {
        manager: SessionManager::new(),
        token: "admin-grant-lifecycle-secret".into(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: SecurityConfig::default(),
        auth: UserStore::new(),
        shares: ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-grant-lifecycle".into(),
        directory: Arc::new(InMemoryDirectory::new()),
        devices: store.clone(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            create_app(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    async fn http_req(
        addr: std::net::SocketAddr,
        method: &str,
        path: &str,
        auth: Option<&str>,
        body: Option<&str>,
    ) -> (u16, String) {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let auth_hdr = auth
            .map(|t| format!("Authorization: Bearer {t}\r\n"))
            .unwrap_or_default();
        let payload = body.unwrap_or("");
        let ct = if body.is_some() {
            "Content-Type: application/json\r\n"
        } else {
            ""
        };
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{auth_hdr}{ct}Content-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut raw = String::new();
        s.read_to_string(&mut raw).await.unwrap();
        let (head, resp_body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
        let code = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .unwrap_or(0);
        (code, resp_body.to_string())
    }

    // 1. Issue default 10-minute (600s) grant -> returns non-secret grant_id
    let (code, body) = http_req(
        addr,
        "POST",
        "/api/v1/devices/grant",
        Some("admin-grant-lifecycle-secret"),
        Some("{}"),
    )
    .await;
    assert_eq!(code, 200, "{body}");
    let issued: serde_json::Value = serde_json::from_str(&body).unwrap();
    let grant_id = issued["grant_id"].as_str().unwrap().to_string();
    let grant_secret = issued["grant"].as_str().unwrap().to_string();
    assert_eq!(issued["expires_in_secs"].as_u64(), Some(600));

    // 2. Owner sees pending status; Bob is forbidden (403)
    let (code_st, body_st) = http_req(
        addr,
        "GET",
        &format!("/api/v1/devices/grant/{grant_id}"),
        Some("admin-grant-lifecycle-secret"),
        None,
    )
    .await;
    assert_eq!(code_st, 200, "{body_st}");
    let st_json: serde_json::Value = serde_json::from_str(&body_st).unwrap();
    assert_eq!(st_json["status"], "pending");

    let (code_bob, _) = http_req(
        addr,
        "GET",
        &format!("/api/v1/devices/grant/{grant_id}"),
        Some(&bob.token),
        None,
    )
    .await;
    assert_eq!(code_bob, 403);

    // 3. Phone enrolls using the grant -> status immediately flips to "consumed" with device_label
    let enroll_body = serde_json::json!({
        "grant": grant_secret,
        "label": "Redmi 14 5G",
        "replace_device_id": bob.device_id.to_string(),
    })
    .to_string();
    let (code_en, body_en) = http_req(
        addr,
        "POST",
        "/api/v1/devices/enroll",
        None,
        Some(&enroll_body),
    )
    .await;
    assert_eq!(code_en, 200, "{body_en}");

    let (code_st2, body_st2) = http_req(
        addr,
        "GET",
        &format!("/api/v1/devices/grant/{grant_id}"),
        Some("admin-grant-lifecycle-secret"),
        None,
    )
    .await;
    assert_eq!(code_st2, 200);
    let st2: serde_json::Value = serde_json::from_str(&body_st2).unwrap();
    assert_eq!(st2["status"], "consumed");
    assert_eq!(st2["device_label"], "Redmi 14 5G");

    // Reusing the same QR grant must fail with 401
    let (code_replay, _) = http_req(
        addr,
        "POST",
        "/api/v1/devices/enroll",
        None,
        Some(&enroll_body),
    )
    .await;
    assert_eq!(code_replay, 401);

    // 4. Explicit revocation of an unused grant invalidates it immediately
    let (code_g2, body_g2) = http_req(
        addr,
        "POST",
        "/api/v1/devices/grant",
        Some("admin-grant-lifecycle-secret"),
        Some(r#"{"ttl_secs":600}"#),
    )
    .await;
    assert_eq!(code_g2, 200);
    let g2: serde_json::Value = serde_json::from_str(&body_g2).unwrap();
    let g2_id = g2["grant_id"].as_str().unwrap();
    let g2_tok = g2["grant"].as_str().unwrap();

    let (code_del, _) = http_req(
        addr,
        "DELETE",
        &format!("/api/v1/devices/grant/{g2_id}"),
        Some("admin-grant-lifecycle-secret"),
        None,
    )
    .await;
    assert_eq!(code_del, 204);

    let (code_use_revoked, _) = http_req(
        addr,
        "POST",
        "/api/v1/devices/enroll",
        None,
        Some(&serde_json::json!({ "grant": g2_tok, "label": "Late Phone" }).to_string()),
    )
    .await;
    assert_eq!(code_use_revoked, 401);
}
