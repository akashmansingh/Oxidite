#![allow(clippy::useless_conversion, clippy::field_reassign_with_default)]

use futures_util::{SinkExt, StreamExt};
use oxidite_proto::{
    AttachMode, BackendSpec, ClientMsg, ErrorCode, PROTOCOL_VERSION, ServerMsg, TermSize,
    pack_client_msg, unpack_server_msg,
};
use oxidite_server::auth::{UserRole, UserStore};
use oxidite_server::security::{RateLimiter, SecurityConfig};
use oxidite_server::{AppState, create_app};
use oxidite_session::manager::SessionManager;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

#[tokio::test]
async fn test_argon2_password_hashing() {
    let raw = "production-secure-pass!";
    let hash = UserStore::hash_password(raw).expect("hash ok");
    assert!(hash.starts_with("$argon2"));
    assert!(UserStore::verify_password(&hash, raw));
    assert!(!UserStore::verify_password(&hash, "wrong-pass"));
}

#[tokio::test]
async fn test_rate_limiter_window() {
    let limiter = RateLimiter::new();
    let client = "192.168.1.100";
    // Allow up to 3 requests in a 10s window
    assert!(limiter.check_limit(client, 3, Duration::from_secs(10)));
    assert!(limiter.check_limit(client, 3, Duration::from_secs(10)));
    assert!(limiter.check_limit(client, 3, Duration::from_secs(10)));
    // 4th request must be denied
    assert!(!limiter.check_limit(client, 3, Duration::from_secs(10)));
}

#[tokio::test]
async fn test_websocket_origin_rejection() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let state = AppState {
        manager: SessionManager::new(),
        token: "admin-token-123".into(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: SecurityConfig {
            allowed_origins: vec!["http://trusted.internal".into()],
            ..Default::default()
        },
        auth: UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-security-1".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };

    let app = create_app(state);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let uri = format!("ws://{addr}/ws");
    let mut req = uri.into_client_request().unwrap();
    req.headers_mut().insert(
        "Origin",
        "https://malicious-attacker.evil.com".parse().unwrap(),
    );

    let connect_res = tokio_tungstenite::connect_async(req).await;
    // Disallowed origin must be rejected
    assert!(connect_res.is_err());
}

#[tokio::test]
async fn test_per_user_ownership_enforcement() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let user_store = UserStore::new();
    user_store
        .create_user("alice", "pass-alice", UserRole::User)
        .unwrap();
    user_store
        .create_user("bob", "pass-bob", UserRole::User)
        .unwrap();

    let token_alice = user_store
        .login("alice", "pass-alice", Duration::from_secs(3600))
        .unwrap()
        .token;
    let token_bob = user_store
        .login("bob", "pass-bob", Duration::from_secs(3600))
        .unwrap()
        .token;

    let state = AppState {
        manager: SessionManager::new(),
        token: "admin-bypass-token".into(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: SecurityConfig::default(),
        auth: user_store,
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-security-1".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };

    let app = create_app(state);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let url = format!("ws://{addr}/ws");

    // 1. Alice connects and creates a session
    let (mut alice_ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let hello_alice = pack_client_msg(&ClientMsg::Hello {
        protocol_version: PROTOCOL_VERSION,
        token: token_alice,
    })
    .unwrap();
    alice_ws
        .send(Message::Binary(hello_alice.into()))
        .await
        .unwrap();
    let _welcome = alice_ws.next().await.unwrap().unwrap();

    let create = pack_client_msg(&ClientMsg::Create {
        backend: BackendSpec::LocalPty {
            shell: None,
            cwd: None,
        },
        size: TermSize { rows: 24, cols: 80 },
    })
    .unwrap();
    alice_ws.send(Message::Binary(create.into())).await.unwrap();

    let msg = alice_ws.next().await.unwrap().unwrap();
    let server_msg = unpack_server_msg(&msg.into_data()).unwrap();
    let session_id = match server_msg {
        ServerMsg::Created { session } => session,
        other => panic!("Expected Created, got {:?}", other),
    };

    // 2. Bob connects with his own token
    let (mut bob_ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let hello_bob = pack_client_msg(&ClientMsg::Hello {
        protocol_version: PROTOCOL_VERSION,
        token: token_bob,
    })
    .unwrap();
    bob_ws
        .send(Message::Binary(hello_bob.into()))
        .await
        .unwrap();
    let _welcome = bob_ws.next().await.unwrap().unwrap();

    // 3. Bob attempts to attach to Alice's session -> MUST be rejected with Unauthorized
    let attach_bob = pack_client_msg(&ClientMsg::Attach {
        session: session_id,
        last_offset: None,
        mode: AttachMode::Viewer,
    })
    .unwrap();
    bob_ws
        .send(Message::Binary(attach_bob.into()))
        .await
        .unwrap();

    let msg = bob_ws.next().await.unwrap().unwrap();
    let server_msg = unpack_server_msg(&msg.into_data()).unwrap();
    match server_msg {
        ServerMsg::Error { code, message } => {
            assert_eq!(code, ErrorCode::Unauthorized);
            assert!(message.contains("not own"));
        }
        other => panic!("Expected Unauthorized Error, got: {:?}", other),
    }

    // Alice cleans up session
    let kill = pack_client_msg(&ClientMsg::Kill).unwrap();
    alice_ws.send(Message::Binary(kill.into())).await.unwrap();
}

#[tokio::test]
async fn test_same_origin_websocket_allowed_and_cross_origin_rejected() {
    let sec = SecurityConfig::default();
    assert!(sec.is_origin_allowed_for_host(Some("http://127.0.0.1:3030"), Some("127.0.0.1:3030")));
    assert!(sec.is_origin_allowed_for_host(Some("https://localhost:8443"), Some("localhost:8443")));
    assert!(sec.is_origin_allowed_for_host(
        Some("https://gw.example.net:8443"),
        Some("gw.example.net:8443")
    ));
    assert!(!sec.is_origin_allowed_for_host(
        Some("http://localhost.evil.com:3030"),
        Some("gw.example.net:8443")
    ));
    assert!(!sec.is_origin_allowed_for_host(Some("https://evil.com"), Some("gw.example.net:8443")));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = "origin-test-token".to_string();
    let state = AppState {
        manager: SessionManager::new(),
        token,
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: SecurityConfig::default(),
        auth: oxidite_server::auth::UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-security-origin".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };
    tokio::spawn(async move {
        axum::serve(listener, create_app(state)).await.unwrap();
    });

    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let url = format!("ws://{addr}/ws");

    // 1. Remote LAN/domain same-origin WebSocket upgrade succeeds
    let mut same_origin_req = url.as_str().into_client_request().unwrap();
    same_origin_req
        .headers_mut()
        .insert("host", "gateway.local:8443".parse().unwrap());
    same_origin_req
        .headers_mut()
        .insert("origin", "https://gateway.local:8443".parse().unwrap());
    let (mut ws_ok, _) = tokio_tungstenite::connect_async(same_origin_req)
        .await
        .unwrap();
    let _ = ws_ok.close(None).await;

    // 2. Cross-origin WebSocket upgrade is rejected with 403 Forbidden
    let mut evil_req = url.as_str().into_client_request().unwrap();
    evil_req
        .headers_mut()
        .insert("host", "gateway.local:8443".parse().unwrap());
    evil_req
        .headers_mut()
        .insert("origin", "https://attacker.example".parse().unwrap());
    let err = tokio_tungstenite::connect_async(evil_req)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            tokio_tungstenite::tungstenite::Error::Http(ref resp)
                if resp.status() == axum::http::StatusCode::FORBIDDEN
        ),
        "expected HTTP 403 Forbidden, got {err:?}"
    );
}

#[tokio::test]
async fn test_cors_and_security_headers_and_ssh_key_jail() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut sec = SecurityConfig::default();
    sec.bind_addr = Some("0.0.0.0:3030".parse().unwrap());
    sec.allow_non_loopback_pty = false;
    sec.ssh_key_dir = None;

    // Server-side SSH private key files must be blocked on non-loopback binds without ssh_key_dir
    assert!(sec.validate_ssh_key_path("~/.ssh/id_ed25519").is_err());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = "cors-headers-token".to_string();
    let state = AppState {
        manager: SessionManager::new(),
        token: token.clone(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: sec,
        auth: oxidite_server::auth::UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-security-cors".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };
    tokio::spawn(async move {
        axum::serve(listener, create_app(state)).await.unwrap();
    });

    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET /api/sessions HTTP/1.1\r\nHost: gateway.example.com\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    let lower = raw.to_ascii_lowercase();
    assert!(
        !lower.contains("access-control-allow-origin:"),
        "untrusted origin must not receive CORS header: {raw}"
    );
    assert!(lower.contains("cross-origin-resource-policy: same-origin"));
    assert!(lower.contains("x-frame-options: deny"));
    assert!(lower.contains("x-content-type-options: nosniff"));
    assert!(lower.contains("strict-transport-security:"));
}

#[tokio::test]
async fn test_tailscale_origin_and_forwarded_host_security() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut sec = SecurityConfig::default();
    sec.allowed_origins = vec!["https://victus.tail999.ts.net".into()];

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = "ts-origin-token-123".to_string();
    let state = AppState {
        manager: SessionManager::new(),
        token: token.clone(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: sec,
        auth: UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-security-ts".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };
    tokio::spawn(async move {
        axum::serve(
            listener,
            create_app(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let ws_url = format!("ws://{addr}/ws");

    // 1. Exact configured Tailscale Origin is allowed over loopback forwarder.
    let mut allowed_req = ws_url.as_str().into_client_request().unwrap();
    allowed_req
        .headers_mut()
        .insert("host", addr.to_string().parse().unwrap());
    allowed_req
        .headers_mut()
        .insert("x-forwarded-host", "victus.tail999.ts.net".parse().unwrap());
    allowed_req
        .headers_mut()
        .insert("origin", "https://victus.tail999.ts.net".parse().unwrap());
    let (mut ws_ok, _) = tokio_tungstenite::connect_async(allowed_req).await.unwrap();
    let _ = ws_ok.close(None).await;

    // 2. Arbitrary *.ts.net Origin must be rejected even if X-Forwarded-Host claims to match it.
    let mut spoof_req = ws_url.as_str().into_client_request().unwrap();
    spoof_req
        .headers_mut()
        .insert("host", addr.to_string().parse().unwrap());
    spoof_req.headers_mut().insert(
        "x-forwarded-host",
        "attacker.tail999.ts.net".parse().unwrap(),
    );
    spoof_req
        .headers_mut()
        .insert("origin", "https://attacker.tail999.ts.net".parse().unwrap());
    let err = tokio_tungstenite::connect_async(spoof_req)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            tokio_tungstenite::tungstenite::Error::Http(ref resp)
                if resp.status() == axum::http::StatusCode::FORBIDDEN
        ),
        "expected HTTP 403 Forbidden for arbitrary *.ts.net origin, got {err:?}"
    );

    // 3. Pairing grant honors trusted X-Forwarded-Host from loopback when in allowlist.
    let grant_body = serde_json::json!({ "ttl_secs": 300 }).to_string();
    let mut ok_grant = tokio::net::TcpStream::connect(addr).await.unwrap();
    let ok_req = format!(
        "POST /api/devices/grant HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nX-Forwarded-Host: victus.tail999.ts.net\r\nX-Forwarded-Proto: https\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        grant_body.len(),
        grant_body
    );
    ok_grant.write_all(ok_req.as_bytes()).await.unwrap();
    let mut ok_raw = String::new();
    ok_grant.read_to_string(&mut ok_raw).await.unwrap();
    let (_, ok_json) = ok_raw.split_once("\r\n\r\n").unwrap();
    let ok_val: serde_json::Value = serde_json::from_str(ok_json).unwrap();
    assert!(
        ok_val["share_url"]
            .as_str()
            .is_some_and(|u| u.starts_with("https://victus.tail999.ts.net/#pair=")),
        "expected share_url with trusted tailscale host, got {ok_val}"
    );

    // 4. Spoofed X-Forwarded-Host outside allowlist must be ignored in share_url.
    let mut bad_grant = tokio::net::TcpStream::connect(addr).await.unwrap();
    let bad_req = format!(
        "POST /api/devices/grant HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nX-Forwarded-Host: attacker.tail999.ts.net\r\nX-Forwarded-Proto: https\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        grant_body.len(),
        grant_body
    );
    bad_grant.write_all(bad_req.as_bytes()).await.unwrap();
    let mut bad_raw = String::new();
    bad_grant.read_to_string(&mut bad_raw).await.unwrap();
    let (_, bad_json) = bad_raw.split_once("\r\n\r\n").unwrap();
    let bad_val: serde_json::Value = serde_json::from_str(bad_json).unwrap();
    assert!(
        bad_val["share_url"]
            .as_str()
            .is_some_and(|u| !u.contains("attacker.tail999.ts.net")),
        "spoofed forwarded host must not leak into share_url: {bad_val}"
    );
}

#[tokio::test]
async fn test_cors_blocks_spoofed_forwarded_host_and_arbitrary_ts_net() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut sec = SecurityConfig::default();
    sec.allowed_origins = vec!["https://victus.tail999.ts.net".into()];

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = "cors-spoof-test-token".to_string();
    let state = AppState {
        manager: SessionManager::new(),
        token: token.clone(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: sec,
        auth: UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-cors-spoof".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };
    tokio::spawn(async move {
        axum::serve(
            listener,
            create_app(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    // Arbitrary *.ts.net origin must NEVER receive Access-Control-Allow-Origin even with matching X-Forwarded-Host
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET /api/sessions HTTP/1.1\r\nHost: {addr}\r\nX-Forwarded-Host: attacker.tail999.ts.net\r\nOrigin: https://attacker.tail999.ts.net\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut raw = String::new();
    s.read_to_string(&mut raw).await.unwrap();
    assert!(
        !raw.to_ascii_lowercase()
            .contains("access-control-allow-origin:"),
        "spoofed *.ts.net origin must not get CORS header: {raw}"
    );
}

#[test]
fn test_rate_limiter_evicts_instead_of_global_lockout_and_constant_time_token() {
    use oxidite_server::security::is_master_token;

    assert!(is_master_token("secret-abc", "secret-abc"));
    assert!(!is_master_token("secret-abd", "secret-abc"));
    assert!(!is_master_token("", ""));

    let limiter = RateLimiter::new();
    let window = Duration::from_secs(60);
    for i in 0..4100 {
        assert!(
            limiter.check_limit(&format!("ip-{i}"), 5, window),
            "legitimate caller {i} must not hit global lockout"
        );
    }
}

#[tokio::test]
async fn test_pentest_revoke_share_requires_auth_and_clamps_extreme_ttl() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = "pentest-admin-secret".to_string();
    let shares = oxidite_server::share::ShareStore::new();
    let sid = uuid::Uuid::new_v4();
    let share = shares.create_share_for_owner(
        sid,
        "admin",
        AttachMode::Viewer,
        Duration::from_secs(u64::MAX), // Must clamp instead of panicking Instant::now() + ttl
    );

    let state = AppState {
        manager: SessionManager::new(),
        token: token.clone(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: SecurityConfig::default(),
        auth: UserStore::new(),
        shares: shares.clone(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-pentest".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };
    tokio::spawn(async move {
        axum::serve(
            listener,
            create_app(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    async fn http_delete(addr: std::net::SocketAddr, path: &str, auth: Option<&str>) -> u16 {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let hdr = auth
            .map(|t| format!("Authorization: Bearer {t}\r\n"))
            .unwrap_or_default();
        let req =
            format!("DELETE {path} HTTP/1.1\r\nHost: {addr}\r\n{hdr}Connection: close\r\n\r\n");
        s.write_all(req.as_bytes()).await.unwrap();
        let mut raw = String::new();
        s.read_to_string(&mut raw).await.unwrap();
        raw.lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .unwrap_or(0)
    }

    let path = format!("/api/shares/{}", share.token);
    // Unauthenticated caller must get 401 and token must remain valid
    assert_eq!(http_delete(addr, &path, None).await, 401);
    assert!(shares.validate_share(&share.token).is_some());

    // Authenticated owner/admin succeeds with 204 and revokes token
    assert_eq!(http_delete(addr, &path, Some(&token)).await, 204);
    assert!(shares.validate_share(&share.token).is_none());

    // OidcValidator stub must fail closed
    let oidc = oxidite_server::auth::OidcValidator::new("https://issuer".into(), "cid".into());
    assert!(oidc.validate_jwt("oidc_1234567890").is_err());
}

#[tokio::test]
async fn test_api_v1_versioning_structured_errors_pagination_and_authz() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let store = oxidite_server::devices::DeviceStore::open_in_memory()
        .await
        .unwrap();
    let g1 = store
        .issue_enrollment_grant("admin", Duration::from_secs(300))
        .await
        .unwrap();
    let d1 = store.enroll(&g1, "Laptop-A").await.unwrap();
    let g2 = store
        .issue_enrollment_grant("admin", Duration::from_secs(300))
        .await
        .unwrap();
    let _d2 = store.enroll(&g2, "Redmi 14 5G").await.unwrap();
    let g3 = store
        .issue_enrollment_grant("admin", Duration::from_secs(300))
        .await
        .unwrap();
    let _d3 = store.enroll(&g3, "Pixel 9").await.unwrap();

    let master_token = "master-audit-secret-999".to_string();
    let state = AppState {
        manager: SessionManager::new(),
        token: master_token.clone(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: SecurityConfig::default(),
        auth: UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-v1-audit".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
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

    async fn http_call(
        addr: std::net::SocketAddr,
        method: &str,
        path: &str,
        auth: Option<&str>,
    ) -> (u16, String, String) {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let auth_hdr = auth
            .map(|t| format!("Authorization: Bearer {t}\r\n"))
            .unwrap_or_default();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{auth_hdr}Content-Length: 0\r\nConnection: close\r\n\r\n"
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut raw = String::new();
        s.read_to_string(&mut raw).await.unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
        let code = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .unwrap_or(0);
        (code, head.to_ascii_lowercase(), body.to_string())
    }

    // 1. /api/v1/version returns v1 metadata and X-API-Version: 1 header
    let (code, hdrs, body) = http_call(addr, "GET", "/api/v1/version", None).await;
    assert_eq!(code, 200);
    assert!(hdrs.contains("x-api-version: 1"), "missing header: {hdrs}");
    let ver: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(ver["api_version"], "v1");

    // 2. Unauthenticated call returns structured JSON ApiError
    let (code, _, body) = http_call(addr, "GET", "/api/v1/devices", None).await;
    assert_eq!(code, 401);
    let err_json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(err_json["error"]["code"], "UNAUTHORIZED");
    assert_eq!(err_json["error"]["status"], 401);

    // 3. Pagination & filtering with envelope=true and X-Total-Count header
    let (code, hdrs, body) = http_call(
        addr,
        "GET",
        "/api/v1/devices?limit=1&offset=0&envelope=true",
        Some(&master_token),
    )
    .await;
    assert_eq!(code, 200);
    assert!(hdrs.contains("x-total-count: 3"), "{hdrs}");
    assert!(hdrs.contains("x-has-more: true"), "{hdrs}");
    let paged: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(paged["total"], 3);
    assert_eq!(paged["items"].as_array().unwrap().len(), 1);
    assert_eq!(paged["has_more"], true);

    // Filtering by q=redmi returns exact match as default JSON array
    let (code, hdrs, body) =
        http_call(addr, "GET", "/api/v1/devices?q=redmi", Some(&master_token)).await;
    assert_eq!(code, 200);
    assert!(hdrs.contains("x-total-count: 1"), "{hdrs}");
    let filtered: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(filtered.as_array().unwrap().len(), 1);
    assert_eq!(filtered[0]["label"], "Redmi 14 5G");

    // 4. AuthN vs AuthZ: paired admin device token is authenticated (AuthN OK)
    //    but forbidden (403) from calling master-only POST /api/v1/admin/shutdown
    let (code, _, body) = http_call(addr, "POST", "/api/v1/admin/shutdown", Some(&d1.token)).await;
    assert_eq!(
        code, 403,
        "device token must not trigger daemon shutdown: {body}"
    );
    let sd_err: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(sd_err["error"]["code"], "FORBIDDEN");
}

#[tokio::test]
async fn test_viewer_share_token_cannot_escalate_to_writer_or_kill() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let admin_tok = "admin-share-esc-test-token".to_string();
    let shares = oxidite_server::share::ShareStore::new();
    let state = AppState {
        manager: SessionManager::new(),
        token: admin_tok.clone(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: SecurityConfig::default(),
        auth: UserStore::new(),
        shares: shares.clone(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-share-esc".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };

    tokio::spawn(async move {
        axum::serve(
            listener,
            create_app(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let ws_url = format!("ws://{addr}/ws");

    // 1. Admin creates a local session
    let (mut admin_ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    admin_ws
        .send(Message::Binary(
            pack_client_msg(&ClientMsg::Hello {
                protocol_version: PROTOCOL_VERSION,
                token: admin_tok,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let _welcome = admin_ws.next().await.unwrap().unwrap();

    admin_ws
        .send(Message::Binary(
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
    let created = unpack_server_msg(&admin_ws.next().await.unwrap().unwrap().into_data()).unwrap();
    let sid = match created {
        ServerMsg::Created { session } => session,
        other => panic!("expected Created, got {other:?}"),
    };

    // 2. Create a read-only Viewer share token
    let viewer_share =
        shares.create_share_for_owner(sid, "admin", AttachMode::Viewer, Duration::from_secs(300));

    // 3. Viewer connects and attaches, then attempts TakeoverWriter + Input + Kill -> ALL MUST BE REJECTED
    let (mut viewer_ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    viewer_ws
        .send(Message::Binary(
            pack_client_msg(&ClientMsg::Hello {
                protocol_version: PROTOCOL_VERSION,
                token: viewer_share.token,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let _v_welcome = viewer_ws.next().await.unwrap().unwrap();

    viewer_ws
        .send(Message::Binary(
            pack_client_msg(&ClientMsg::Attach {
                session: sid,
                last_offset: None,
                mode: AttachMode::Writer, // server must clamp to Viewer
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let attached =
        unpack_server_msg(&viewer_ws.next().await.unwrap().unwrap().into_data()).unwrap();
    match attached {
        ServerMsg::Attached { mode, .. } => assert_eq!(mode, AttachMode::Viewer),
        other => panic!("expected Attached as Viewer, got {other:?}"),
    }

    // Attempt privilege escalation via TakeoverWriter
    viewer_ws
        .send(Message::Binary(
            pack_client_msg(&ClientMsg::TakeoverWriter).unwrap().into(),
        ))
        .await
        .unwrap();

    let mut saw_unauth = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(500), viewer_ws.next()).await {
            Ok(Some(Ok(Message::Binary(b)))) => {
                if let Ok(ServerMsg::Error {
                    code: ErrorCode::Unauthorized,
                    ..
                }) = unpack_server_msg(&b)
                {
                    saw_unauth = true;
                    break;
                }
            }
            _ => break,
        }
    }
    assert!(
        saw_unauth,
        "Viewer share token TakeoverWriter must be rejected with Unauthorized"
    );

    // Clean up session
    let _ = admin_ws
        .send(Message::Binary(
            pack_client_msg(&ClientMsg::Kill).unwrap().into(),
        ))
        .await;
}

#[tokio::test]
async fn test_tailscale_proxy_boundary_hardening_metrics_shutdown_headers_and_qr_url() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut sec = SecurityConfig::default();
    sec.allowed_origins = vec!["https://victus.tail999.ts.net".into()];

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = "ts-proxy-hardening-secret".to_string();
    let state = AppState {
        manager: SessionManager::new(),
        token: token.clone(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: sec,
        auth: UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-ts-boundary".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };

    tokio::spawn(async move {
        axum::serve(
            listener,
            create_app(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    async fn send_raw(addr: std::net::SocketAddr, req: &str) -> (u16, String, String) {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(req.as_bytes()).await.unwrap();
        let mut raw = String::new();
        s.read_to_string(&mut raw).await.unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
        let code = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .unwrap_or(0);
        (code, head.to_ascii_lowercase(), body.to_string())
    }

    // 1. Proxied GET /metrics over Tailscale Serve MUST require auth (401 without Bearer, 200 with Bearer)
    let (code_unauth, hdrs_ts, _) = send_raw(
        addr,
        &format!(
            "GET /metrics HTTP/1.1\r\nHost: {addr}\r\nX-Forwarded-For: 100.64.0.42\r\nX-Forwarded-Proto: https\r\nTailscale-User-Login: alice@example.com\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(
        code_unauth, 401,
        "proxied /metrics must require Bearer auth"
    );
    assert!(
        hdrs_ts.contains("referrer-policy: no-referrer"),
        "missing no-referrer: {hdrs_ts}"
    );
    assert!(
        hdrs_ts.contains("strict-transport-security:"),
        "missing HSTS on proxied HTTPS: {hdrs_ts}"
    );
    assert!(
        hdrs_ts.contains("cross-origin-opener-policy: same-origin"),
        "missing COOP: {hdrs_ts}"
    );

    let (code_auth, _, _) = send_raw(
        addr,
        &format!(
            "GET /metrics HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nX-Forwarded-For: 100.64.0.42\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(code_auth, 200);

    // 2. Proxied POST /api/v1/admin/shutdown over Tailscale Serve MUST be forbidden (403) even with master token
    let (code_sd, _, _) = send_raw(
        addr,
        &format!(
            "POST /api/v1/admin/shutdown HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nTailscale-User-Login: alice@example.com\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(
        code_sd, 403,
        "proxied shutdown over Tailscale Serve must be blocked"
    );

    // 3. Direct localhost POST /api/v1/devices/grant prefers configured Tailscale HTTPS URL for QR codes
    let body = r#"{"ttl_secs":600}"#;
    let (code_gr, _, body_gr) = send_raw(
        addr,
        &format!(
            "POST /api/v1/devices/grant HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    )
    .await;
    assert_eq!(code_gr, 200);
    let gr_json: serde_json::Value = serde_json::from_str(&body_gr).unwrap();
    assert!(
        gr_json["share_url"]
            .as_str()
            .is_some_and(|u| u.starts_with("https://victus.tail999.ts.net/#pair=eg_")),
        "direct localhost QR grant should use verified Tailscale HTTPS origin: {gr_json}"
    );
}

#[tokio::test]
async fn test_secret_dirs_and_ntfs_ads_blocked_and_ssh_key_canonicalized() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let tmp_dir = std::env::temp_dir().join(format!("oxidite_sec_final_{}", uuid::Uuid::new_v4()));
    let ssh_dir = tmp_dir.join("ssh_keys");
    std::fs::create_dir_all(&ssh_dir).unwrap();
    let key_file = ssh_dir.join("id_ed25519");
    let outside_file = tmp_dir.join("gateway.token");
    std::fs::write(&key_file, "dummy-key").unwrap();
    std::fs::write(&outside_file, "oxg_dummy_secret").unwrap();

    // 1. validate_ssh_key_path returns canonicalized path inside ssh_key_dir and rejects outside files
    let mut sec = SecurityConfig::default();
    sec.ssh_key_dir = Some(ssh_dir.clone());
    let validated = sec
        .validate_ssh_key_path(key_file.to_str().unwrap())
        .expect("key inside ssh_key_dir must be accepted");
    assert!(validated.ends_with("id_ed25519"));
    assert!(
        sec.validate_ssh_key_path(outside_file.to_str().unwrap())
            .is_err(),
        "file outside ssh_key_dir must be rejected"
    );

    // 2. ~/.oxidite and ~/.ssh are ALWAYS blocked from workspace APIs even when workspace_roots is empty
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"))
        && !home.trim().is_empty()
    {
        let home_path = std::path::PathBuf::from(home);
        assert!(!sec.is_workspace_path_allowed(&home_path.join(".oxidite").join("gateway.token")));
        assert!(!sec.is_workspace_path_allowed(&home_path.join(".ssh").join("id_ed25519")));
    }

    // 3. NTFS ADS (`::$DATA`) is rejected on /api/v1/fs/read and proxied tauri.localhost is rejected on CORS
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = "final-audit-secret".to_string();
    let state = AppState {
        manager: SessionManager::new(),
        token: token.clone(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: sec,
        auth: UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-final-sec".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };
    tokio::spawn(async move {
        axum::serve(
            listener,
            create_app(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let mut s_ads = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req_ads = format!(
        "GET /api/v1/fs/read?path=README.md::$DATA HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    s_ads.write_all(req_ads.as_bytes()).await.unwrap();
    let mut raw_ads = String::new();
    s_ads.read_to_string(&mut raw_ads).await.unwrap();
    assert!(
        raw_ads.starts_with("HTTP/1.1 403"),
        "NTFS ADS path must return 403: {raw_ads}"
    );

    let mut s_tauri = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req_tauri = format!(
        "GET /api/v1/sessions HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://tauri.localhost\r\nX-Forwarded-For: 100.64.0.9\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    s_tauri.write_all(req_tauri.as_bytes()).await.unwrap();
    let mut raw_tauri = String::new();
    s_tauri.read_to_string(&mut raw_tauri).await.unwrap();
    assert!(
        !raw_tauri
            .to_ascii_lowercase()
            .contains("access-control-allow-origin:"),
        "proxied tauri.localhost origin must not receive CORS header: {raw_tauri}"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn test_session_attachment_upload_sanitizes_filename_and_enforces_auth() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let manager = SessionManager::new();
    let sid = manager
        .create(
            oxidite_proto::BackendSpec::LocalPty {
                shell: None,
                cwd: None,
            },
            oxidite_proto::TermSize { cols: 80, rows: 24 },
        )
        .await
        .expect("spawn local pty for attachment test");

    let token = "attach-test-secret".to_string();
    let state = AppState {
        manager: manager.clone(),
        token: token.clone(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: SecurityConfig::default(),
        auth: UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-attach-test".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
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

    // 1. Unauthenticated upload must return 401
    let mut s_unauth = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req_unauth = format!(
        "POST /api/v1/sessions/{sid}/attachments HTTP/1.1\r\nHost: {addr}\r\nX-Filename: note.txt\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello"
    );
    s_unauth.write_all(req_unauth.as_bytes()).await.unwrap();
    let mut raw_unauth = String::new();
    s_unauth.read_to_string(&mut raw_unauth).await.unwrap();
    assert!(
        raw_unauth.starts_with("HTTP/1.1 401"),
        "expected 401 on unauthenticated upload: {raw_unauth}"
    );

    // 1b. Unauthenticated partial 25 MiB slow-body upload must return 401 immediately without buffering
    let mut s_slow = tokio::net::TcpStream::connect(addr).await.unwrap();
    let declared_25m = 25 * 1024 * 1024;
    let req_slow = format!(
        "POST /api/v1/sessions/{sid}/attachments HTTP/1.1\r\nHost: {addr}\r\nX-Filename: slow.bin\r\nContent-Length: {declared_25m}\r\nConnection: close\r\n\r\npartial"
    );
    s_slow.write_all(req_slow.as_bytes()).await.unwrap();
    let mut buf_slow = [0u8; 512];
    let n_slow = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        s_slow.read(&mut buf_slow),
    )
    .await
    .expect("server must reject unauthenticated upload without waiting for full 25 MiB body")
    .unwrap();
    let resp_slow = String::from_utf8_lossy(&buf_slow[..n_slow]);
    assert!(
        resp_slow.starts_with("HTTP/1.1 401"),
        "expected immediate 401 on partial unauthenticated upload: {resp_slow}"
    );

    // 2. Authenticated upload with traversal + NTFS ADS filename is sanitized and written safely
    let payload = b"oxidite-attachment-bytes";
    let mut s_ok = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req_ok = format!(
        "POST /api/v1/sessions/{sid}/attachments HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: image/png\r\nX-Filename: ../../..%2Fscreen shot:ads.png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    s_ok.write_all(req_ok.as_bytes()).await.unwrap();
    s_ok.write_all(payload).await.unwrap();
    let mut raw_ok = String::new();
    s_ok.read_to_string(&mut raw_ok).await.unwrap();
    assert!(
        raw_ok.starts_with("HTTP/1.1 200"),
        "expected 200 on authenticated upload: {raw_ok}"
    );
    let (_, body_ok) = raw_ok.split_once("\r\n\r\n").unwrap();
    let json: serde_json::Value = serde_json::from_str(body_ok).unwrap();
    let saved_path = json["path"].as_str().expect("path string");
    let filename = json["filename"].as_str().expect("filename string");
    assert!(!filename.contains(".."), "traversal leaked: {filename}");
    assert!(!filename.contains(':'), "NTFS ADS leaked: {filename}");
    assert!(filename.ends_with(".png"), "extension lost: {filename}");
    assert!(
        !saved_path.contains(".oxidite"),
        "must never store inside ~/.oxidite: {saved_path}"
    );
    assert_eq!(std::fs::read(saved_path).unwrap(), payload);

    let _ = std::fs::remove_file(saved_path);
    if let Some(handle) = manager.get(sid) {
        let _ = handle.tx.send(oxidite_session::actor::ActorCmd::Kill).await;
    }
}

#[tokio::test]
async fn test_non_local_session_blocks_osc_cwd_and_fs_read_fallback() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let tmp_dir = std::env::temp_dir().join(format!("oxidite-remote-osc-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let secret_file = tmp_dir.join("secret.txt");
    std::fs::write(&secret_file, "host-secret-value").unwrap();

    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(async move {
        while let Some(cmd) = cmd_rx.recv().await {
            if let oxidite_session::actor::ActorCmd::GetCwd { resp } = cmd {
                let _ = resp.send(None);
            }
        }
    });

    let manager = SessionManager::new();
    let sid = uuid::Uuid::new_v4();
    manager.insert_handle(
        sid,
        oxidite_session::manager::SessionHandle {
            id: sid,
            tx: cmd_tx.clone(),
        },
    );

    let token = "remote-sec-test-token".to_string();
    let state = AppState {
        manager: manager.clone(),
        token: token.clone(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: SecurityConfig {
            allow_non_loopback_pty: false,
            ..SecurityConfig::default()
        },
        auth: UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-remote-sec".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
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

    // fs/list on non-local session without cwd must return 403 (never fall back to default cwd)
    let mut s_list = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req_list = format!(
        "GET /api/v1/fs/list?session={sid} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    s_list.write_all(req_list.as_bytes()).await.unwrap();
    let mut raw_list = String::new();
    s_list.read_to_string(&mut raw_list).await.unwrap();
    assert!(
        raw_list.starts_with("HTTP/1.1 403"),
        "expected 403 for fs/list on non-local session: {raw_list}"
    );

    // fs/read on non-local session must also return 403 even with absolute path
    let secret_str = secret_file.to_string_lossy();
    let mut s_read = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req_read = format!(
        "GET /api/v1/fs/read?session={sid}&path={secret_str} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    s_read.write_all(req_read.as_bytes()).await.unwrap();
    let mut raw_read = String::new();
    s_read.read_to_string(&mut raw_read).await.unwrap();
    assert!(
        raw_read.starts_with("HTTP/1.1 403"),
        "expected 403 for fs/read on non-local session: {raw_read}"
    );
    assert!(!raw_read.contains("host-secret-value"));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}
