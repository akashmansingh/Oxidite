//! Integration tests exercising `oxidite-client` against a real in-process `oxidited` gateway.

use oxidite_client::{
    ClientError, EndpointCandidate, EndpointProfile, GrantLifecycleState, LinkState, RestClient,
    SessionClientConfig, SessionClientHandle, SessionEvent, SessionTarget, TlsPolicy,
    TransportKind, endpoint::race_endpoints, rest::UserSettingsDto,
};
use oxidite_proto::{AttachMode, BackendSpec, ErrorCode, ReplayStart, TermSize};
use oxidite_server::{AppState, create_app};
use oxidite_session::manager::SessionManager;
use std::time::Duration;
use tokio::net::TcpListener;
use url::Url;

async fn spawn_test_gateway() -> (std::net::SocketAddr, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = "test-client-core-token-987654".to_string();
    let state = AppState {
        manager: SessionManager::new(),
        token: token.clone(),
        static_dir: "web/dist".into(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: oxidite_server::security::SecurityConfig::default(),
        auth: oxidite_server::auth::UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: oxidite_server::security::RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-client-test".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };
    let app = create_app(state);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (addr, token)
}

#[tokio::test]
async fn rest_client_overview_and_device_lifecycle() {
    let (addr, token) = spawn_test_gateway().await;
    let base = format!("http://{addr}");

    let rest = RestClient::new(&base, TlsPolicy::Plain, Some(token)).unwrap();
    rest.health().await.unwrap();

    let ver = rest.version().await.unwrap();
    assert_eq!(ver.api_version, "v1");

    let overview = rest.overview().await.unwrap();
    assert_eq!(overview.sessions.total, 0);

    let nodes = rest.list_nodes().await.unwrap();
    assert_eq!(nodes.len(), 1);
    assert!(nodes[0].healthy);

    let shells = rest.list_shells().await.unwrap();
    assert!(!shells.is_empty());

    let prefs = UserSettingsDto {
        font_size: 16,
        cursor_style: "bar".to_string(),
        ..Default::default()
    };
    let saved = rest.put_settings(&prefs).await.unwrap();
    assert_eq!(saved.font_size, 16);
    assert_eq!(rest.get_settings().await.unwrap().cursor_style, "bar");

    let grant = rest.create_grant().await.unwrap();
    assert!(grant.grant.starts_with("eg_"));
    let pending_status = rest.grant_status(&grant.grant_id).await.unwrap();
    assert_eq!(pending_status.status, GrantLifecycleState::Pending);

    let enrolled = rest
        .enroll_device(&grant.grant, "Rust Client Test", None)
        .await
        .unwrap();
    assert!(enrolled.token.starts_with("od1."));
    let consumed_status = rest.grant_status(&grant.grant_id).await.unwrap();
    assert_eq!(consumed_status.status, GrantLifecycleState::Consumed);

    let grant2 = rest.create_grant().await.unwrap();
    rest.revoke_grant(&grant2.grant_id).await.unwrap();
    assert_eq!(
        rest.grant_status(&grant2.grant_id).await.unwrap().status,
        GrantLifecycleState::Revoked
    );

    rest.rename_device(&enrolled.device_id, "Renamed Laptop")
        .await
        .unwrap();
    let devices = rest.list_devices(false).await.unwrap();
    assert!(
        devices
            .iter()
            .any(|d| d.device_id == enrolled.device_id && d.label == "Renamed Laptop")
    );

    rest.revoke_device(&enrolled.device_id).await.unwrap();
    let active_after = rest.list_devices(false).await.unwrap();
    assert!(
        active_after
            .iter()
            .all(|d| d.device_id != enrolled.device_id)
    );

    let bad_client = RestClient::new(&base, TlsPolicy::Plain, Some("wrong-token".into())).unwrap();
    let err = bad_client.list_devices(false).await.unwrap_err();
    assert!(matches!(err, ClientError::Api { status: 401, .. }));
}

#[tokio::test]
async fn session_client_create_attach_resume_and_unauthorized_pause() {
    let (addr, token) = spawn_test_gateway().await;
    let base_url = Url::parse(&format!("http://{addr}")).unwrap();

    // 1. Wrong token pauses on Unauthorized instead of spinning forever.
    let bad_cfg = SessionClientConfig::from_base_url(
        &base_url,
        TlsPolicy::Plain,
        "wrong-token",
        SessionTarget::Create {
            backend: BackendSpec::LocalPty {
                shell: None,
                cwd: None,
            },
            size: TermSize { rows: 24, cols: 80 },
        },
        TermSize { rows: 24, cols: 80 },
    )
    .unwrap();
    let (bad_handle, mut bad_rx) = SessionClientHandle::spawn(bad_cfg);

    let mut saw_unauth = false;
    for _ in 0..10 {
        match tokio::time::timeout(Duration::from_secs(5), bad_rx.recv())
            .await
            .expect("expected event from bad_handle")
        {
            Some(SessionEvent::Unauthorized) => {
                saw_unauth = true;
                break;
            }
            Some(SessionEvent::Error { code, .. }) => {
                assert_eq!(code, ErrorCode::Unauthorized);
            }
            Some(_) => {}
            None => break,
        }
    }
    assert!(saw_unauth, "expected Unauthorized event");

    // Resume cleanly with valid token via set_token + reconnect_now.
    bad_handle.set_token(token.clone()).await.unwrap();
    bad_handle.reconnect_now().await.unwrap();

    let mut created_id = None;
    let mut last_offset = 0_u64;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(2), bad_rx.recv()).await {
            match ev {
                SessionEvent::Created(id) => created_id = Some(id),
                SessionEvent::Snapshot { offset, .. } => {
                    last_offset = offset;
                    if created_id.is_some() {
                        break;
                    }
                }
                SessionEvent::Output { offset, bytes } => {
                    last_offset = offset.saturating_add(bytes.len() as u64);
                    if created_id.is_some() {
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    let session_id = created_id.expect("session should be created after set_token");
    bad_handle.detach().await.unwrap();

    // 2. Reattach as Viewer using the exact offset -> must get ReplayStart::Replay (no duplicate bytes).
    let resume_cfg = SessionClientConfig::from_base_url(
        &base_url,
        TlsPolicy::Plain,
        token.clone(),
        SessionTarget::Attach {
            session_id,
            mode: AttachMode::Viewer,
            last_offset: Some(last_offset),
        },
        TermSize { rows: 24, cols: 80 },
    )
    .unwrap();
    let (resume_handle, mut resume_rx) = SessionClientHandle::spawn(resume_cfg);

    let mut saw_replay_attach = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(SessionEvent::Attached { mode, start, .. })) =
            tokio::time::timeout(Duration::from_secs(2), resume_rx.recv()).await
        {
            assert_eq!(mode, AttachMode::Viewer);
            assert!(matches!(start, ReplayStart::Replay { from } if from == last_offset));
            saw_replay_attach = true;
            break;
        }
    }
    assert!(saw_replay_attach, "expected Replay attach on resume");
    resume_handle.kill().await.unwrap();

    // Wait briefly for LinkChanged(Closed) after Kill.
    let mut closed = false;
    for _ in 0..10 {
        if let Ok(Some(SessionEvent::LinkChanged(LinkState::Closed))) =
            tokio::time::timeout(Duration::from_secs(2), resume_rx.recv()).await
        {
            closed = true;
            break;
        }
    }
    assert!(closed, "expected Closed state after Kill");
}

#[tokio::test]
async fn race_endpoints_selects_live_and_rejects_mismatched_pin() {
    let (addr, _token) = spawn_test_gateway().await;

    // Pick a closed port to ensure racing skips unreachable endpoints cleanly.
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_port = dead_listener.local_addr().unwrap().port();
    drop(dead_listener);

    let profile = EndpointProfile {
        gateway_id: "test-gw".into(),
        candidates: vec![
            EndpointCandidate::new(
                TransportKind::UsbAdb,
                format!("http://127.0.0.1:{dead_port}"),
            ),
            EndpointCandidate::new(TransportKind::Lan, format!("http://{addr}")),
        ],
        tls_policy: TlsPolicy::Plain,
    };
    let winner = race_endpoints(&profile, Duration::from_millis(500))
        .await
        .unwrap();
    assert_eq!(winner.candidate.kind, TransportKind::Lan);

    // Pinned TLS policy must reject plaintext HTTP candidates even when reachable.
    let pinned_http = EndpointProfile {
        gateway_id: "test-gw".into(),
        candidates: vec![EndpointCandidate::new(
            TransportKind::Lan,
            format!("http://{addr}"),
        )],
        tls_policy: TlsPolicy::PinnedCertSha256([0x42; 32]),
    };
    assert!(
        race_endpoints(&pinned_http, Duration::from_millis(500))
            .await
            .is_err()
    );
}
