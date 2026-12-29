#![allow(clippy::useless_conversion, clippy::field_reassign_with_default)]

use futures_util::{SinkExt, StreamExt};
use oxidite_proto::{
    AttachMode, BackendSpec, ClientMsg, PROTOCOL_VERSION, ServerMsg, TermSize, pack_client_msg,
    unpack_server_msg,
};
use oxidite_server::{AppState, create_app};
use oxidite_session::manager::SessionManager;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

#[tokio::test]
async fn test_websocket_session_lifecycle() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let token = "test-token-secret-12345".to_string();
    let state = AppState {
        manager: SessionManager::new(),
        token: token.clone(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: oxidite_server::security::SecurityConfig::default(),
        auth: oxidite_server::auth::UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: oxidite_server::security::RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-test-1".into(),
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
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(&url).await.unwrap();

    // 1. Send Hello handshake
    let hello = pack_client_msg(&ClientMsg::Hello {
        protocol_version: PROTOCOL_VERSION,
        token,
    })
    .unwrap();
    ws_stream.send(Message::Binary(hello.into())).await.unwrap();

    // 2. Receive Welcome
    let msg = tokio::time::timeout(Duration::from_secs(5), ws_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let server_msg = unpack_server_msg(&msg.into_data()).unwrap();
    assert!(matches!(server_msg, ServerMsg::Welcome { .. }));

    // 3. Create Session
    let create = pack_client_msg(&ClientMsg::Create {
        backend: BackendSpec::LocalPty {
            shell: None,
            cwd: None,
        },
        size: TermSize { rows: 24, cols: 80 },
    })
    .unwrap();
    ws_stream
        .send(Message::Binary(create.into()))
        .await
        .unwrap();

    let msg = tokio::time::timeout(Duration::from_secs(5), ws_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let server_msg = unpack_server_msg(&msg.into_data()).unwrap();
    let session_id = match server_msg {
        ServerMsg::Created { session } => session,
        other => panic!("Expected ServerMsg::Created, got: {:?}", other),
    };

    // 4. Attach to session
    let attach = pack_client_msg(&ClientMsg::Attach {
        session: session_id,
        last_offset: None,
        mode: AttachMode::Writer,
    })
    .unwrap();
    ws_stream
        .send(Message::Binary(attach.into()))
        .await
        .unwrap();

    let msg = tokio::time::timeout(Duration::from_secs(5), ws_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let server_msg = unpack_server_msg(&msg.into_data()).unwrap();
    assert!(matches!(server_msg, ServerMsg::Attached { .. }));

    // 5. Send Ping and receive Pong
    let ping = pack_client_msg(&ClientMsg::Ping { nonce: 99999 }).unwrap();
    ws_stream.send(Message::Binary(ping.into())).await.unwrap();

    // Loop until we get pong or output
    let mut got_pong = false;
    for _ in 0..10 {
        if let Ok(Some(Ok(m))) =
            tokio::time::timeout(Duration::from_secs(2), ws_stream.next()).await
        {
            let smsg = unpack_server_msg(&m.into_data()).unwrap();
            if let ServerMsg::Pong { nonce } = smsg {
                assert_eq!(nonce, 99999);
                got_pong = true;
                break;
            }
        }
    }
    assert!(got_pong);

    // 6. Send Kill
    let kill = pack_client_msg(&ClientMsg::Kill).unwrap();
    ws_stream.send(Message::Binary(kill.into())).await.unwrap();
}

#[tokio::test]
async fn test_websocket_ssh_host_key_prompt_and_acceptance() {
    let (ssh_addr, expected_fp) =
        oxidite_ssh::test_support::spawn_test_ssh_server("deploy", "hunter2").await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let token = "test-token-ssh-999".to_string();
    let state = AppState {
        manager: SessionManager::new(),
        token: token.clone(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: oxidite_server::security::SecurityConfig::default(),
        auth: oxidite_server::auth::UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: oxidite_server::security::RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-test-1".into(),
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
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(&url).await.unwrap();

    // Send Hello
    let hello = pack_client_msg(&ClientMsg::Hello {
        protocol_version: PROTOCOL_VERSION,
        token,
    })
    .unwrap();
    ws_stream.send(Message::Binary(hello.into())).await.unwrap();

    let _welcome = ws_stream.next().await.unwrap().unwrap();

    // Create SSH backend
    let ssh_spec = oxidite_proto::BackendSpec::Ssh {
        host: ssh_addr.ip().to_string(),
        port: ssh_addr.port(),
        user: "deploy".into(),
        auth: oxidite_proto::AuthSpec::Password("hunter2".into()),
        multiplexer: oxidite_proto::Multiplexer::Tmux,
    };
    let create = pack_client_msg(&ClientMsg::Create {
        backend: ssh_spec,
        size: TermSize { rows: 24, cols: 80 },
    })
    .unwrap();
    ws_stream
        .send(Message::Binary(create.into()))
        .await
        .unwrap();

    // Expect HostKeyPrompt
    let msg = tokio::time::timeout(std::time::Duration::from_secs(5), ws_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let server_msg = unpack_server_msg(&msg.into_data()).unwrap();
    let expected_host = ssh_addr.ip().to_string();
    assert!(
        matches!(
            server_msg,
            ServerMsg::HostKeyPrompt {
                ref host,
                ref fingerprint,
                known: oxidite_proto::HostKeyStatus::Unknown
            } if host == &expected_host && fingerprint == &expected_fp
        ),
        "unexpected server message: {server_msg:?}"
    );

    // Accept host key
    let decision = pack_client_msg(&ClientMsg::HostKeyDecision { accept: true }).unwrap();
    ws_stream
        .send(Message::Binary(decision.into()))
        .await
        .unwrap();

    // Expect Created
    let msg = tokio::time::timeout(std::time::Duration::from_secs(5), ws_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let server_msg = unpack_server_msg(&msg.into_data()).unwrap();
    let session_id = match server_msg {
        ServerMsg::Created { session } => session,
        other => panic!("expected Created, got {other:?}"),
    };

    // Attach and verify real SSH echo output
    let attach = pack_client_msg(&ClientMsg::Attach {
        session: session_id,
        last_offset: None,
        mode: oxidite_proto::AttachMode::Writer,
    })
    .unwrap();
    ws_stream
        .send(Message::Binary(attach.into()))
        .await
        .unwrap();

    let input = pack_client_msg(&ClientMsg::Input(b"hello-ssh\n".to_vec())).unwrap();
    ws_stream.send(Message::Binary(input.into())).await.unwrap();

    let mut collected = Vec::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(Message::Binary(data)))) =
            tokio::time::timeout(std::time::Duration::from_secs(2), ws_stream.next()).await
            && let Ok(ServerMsg::Snapshot { bytes, .. } | ServerMsg::Output { bytes, .. }) =
                unpack_server_msg(&data)
        {
            collected.extend_from_slice(&bytes);
            let text = String::from_utf8_lossy(&collected);
            if text.contains("ready") && text.contains("hello-ssh") {
                break;
            }
        }
    }
    let output = String::from_utf8_lossy(&collected);
    assert!(
        output.contains("ready") && output.contains("hello-ssh"),
        "expected SSH banner and echo output, got {output:?}"
    );
}

#[tokio::test]
async fn test_websocket_ssh_mismatch_and_bad_password_refused() {
    let (ssh_addr, _fp) =
        oxidite_ssh::test_support::spawn_test_ssh_server("deploy", "hunter2").await;

    let known_hosts = oxidite_ssh::KnownHostsStore::new();
    known_hosts.trust(
        oxidite_ssh::host_key_id(&ssh_addr.ip().to_string(), ssh_addr.port()),
        "SHA256:stale-wrong-key".into(),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = "test-token-ssh-mismatch".to_string();
    let state = AppState {
        manager: SessionManager::new(),
        token: token.clone(),
        known_hosts,
        security: oxidite_server::security::SecurityConfig::default(),
        auth: oxidite_server::auth::UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: oxidite_server::security::RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-test-1".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };

    tokio::spawn(async move {
        axum::serve(listener, create_app(state)).await.unwrap();
    });

    let url = format!("ws://{addr}/ws");
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let hello = pack_client_msg(&ClientMsg::Hello {
        protocol_version: PROTOCOL_VERSION,
        token,
    })
    .unwrap();
    ws_stream.send(Message::Binary(hello.into())).await.unwrap();
    let _ = ws_stream.next().await.unwrap().unwrap();

    // 1. Mismatched host key is refused without prompting
    let create_mismatch = pack_client_msg(&ClientMsg::Create {
        backend: oxidite_proto::BackendSpec::Ssh {
            host: ssh_addr.ip().to_string(),
            port: ssh_addr.port(),
            user: "deploy".into(),
            auth: oxidite_proto::AuthSpec::Password("hunter2".into()),
            multiplexer: oxidite_proto::Multiplexer::None,
        },
        size: TermSize { rows: 24, cols: 80 },
    })
    .unwrap();
    ws_stream
        .send(Message::Binary(create_mismatch.into()))
        .await
        .unwrap();

    let msg = tokio::time::timeout(std::time::Duration::from_secs(5), ws_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let err_msg = unpack_server_msg(&msg.into_data()).unwrap();
    assert!(
        matches!(err_msg, ServerMsg::Error { ref message, .. } if message.to_lowercase().contains("mismatch")),
        "expected mismatch error, got {err_msg:?}"
    );

    // 2. Unknown host key accepted + wrong password must fail with Error
    let (ssh_addr2, _) =
        oxidite_ssh::test_support::spawn_test_ssh_server("deploy", "hunter2").await;
    let create_bad_pw = pack_client_msg(&ClientMsg::Create {
        backend: oxidite_proto::BackendSpec::Ssh {
            host: ssh_addr2.ip().to_string(),
            port: ssh_addr2.port(),
            user: "deploy".into(),
            auth: oxidite_proto::AuthSpec::Password("wrong-pw".into()),
            multiplexer: oxidite_proto::Multiplexer::None,
        },
        size: TermSize { rows: 24, cols: 80 },
    })
    .unwrap();
    ws_stream
        .send(Message::Binary(create_bad_pw.into()))
        .await
        .unwrap();

    let prompt = tokio::time::timeout(std::time::Duration::from_secs(5), ws_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(
        unpack_server_msg(&prompt.into_data()).unwrap(),
        ServerMsg::HostKeyPrompt { .. }
    ));

    let accept = pack_client_msg(&ClientMsg::HostKeyDecision { accept: true }).unwrap();
    ws_stream
        .send(Message::Binary(accept.into()))
        .await
        .unwrap();

    let err = tokio::time::timeout(std::time::Duration::from_secs(5), ws_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let err_msg = unpack_server_msg(&err.into_data()).unwrap();
    assert!(
        matches!(
            err_msg,
            ServerMsg::Error {
                code: oxidite_proto::ErrorCode::BackendError,
                ..
            }
        ),
        "expected BackendError for bad password, got {err_msg:?}"
    );
}

struct FastExitMockBackend {
    rx: Option<tokio::sync::mpsc::Receiver<oxidite_session::BackendEvent>>,
}

impl oxidite_session::Backend for FastExitMockBackend {
    fn write<'life0, 'life1, 'async_trait>(
        &'life0 mut self,
        _bytes: &'life1 [u8],
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = oxidite_session::Result<()>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Ok(()) })
    }
    fn resize<'life0, 'async_trait>(
        &'life0 mut self,
        _size: TermSize,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = oxidite_session::Result<()>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Ok(()) })
    }
    fn events(&mut self) -> tokio::sync::mpsc::Receiver<oxidite_session::BackendEvent> {
        self.rx.take().unwrap()
    }
    fn kill<'life0, 'async_trait>(
        &'life0 mut self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = oxidite_session::Result<()>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn test_early_exit_attach_reports_exit_code_not_not_found() {
    let manager = SessionManager::new();
    let (ev_tx, ev_rx) = tokio::sync::mpsc::channel(4);
    ev_tx
        .send(oxidite_session::BackendEvent::Exited(Some(7)))
        .await
        .unwrap();
    let sid = uuid::Uuid::new_v4();
    manager.create_with_backend(
        sid,
        TermSize { rows: 24, cols: 80 },
        Box::new(FastExitMockBackend { rx: Some(ev_rx) }),
    );
    tokio::time::sleep(Duration::from_millis(30)).await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = "early-exit-token".to_string();
    let state = AppState {
        manager,
        token: token.clone(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: oxidite_server::security::SecurityConfig::default(),
        auth: oxidite_server::auth::UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: oxidite_server::security::RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-early-exit".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };
    tokio::spawn(async move {
        axum::serve(listener, create_app(state)).await.unwrap();
    });

    let url = format!("ws://{addr}/ws");
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    ws_stream
        .send(Message::Binary(
            pack_client_msg(&ClientMsg::Hello {
                protocol_version: PROTOCOL_VERSION,
                token,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let _welcome = ws_stream.next().await.unwrap().unwrap();

    ws_stream
        .send(Message::Binary(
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

    let mut saw_exit_code = false;
    let mut saw_session_exited_err = false;
    for _ in 0..4 {
        if let Ok(Some(Ok(Message::Binary(data)))) =
            tokio::time::timeout(Duration::from_secs(2), ws_stream.next()).await
        {
            match unpack_server_msg(&data).unwrap() {
                ServerMsg::Exit { code: Some(7) } => saw_exit_code = true,
                ServerMsg::Error {
                    code: oxidite_proto::ErrorCode::SessionExited,
                    ..
                } => saw_session_exited_err = true,
                _ => {}
            }
        }
    }
    assert!(saw_exit_code, "expected ServerMsg::Exit with code 7");
    assert!(
        saw_session_exited_err,
        "expected ErrorCode::SessionExited instead of SessionNotFound"
    );
}

#[tokio::test]
async fn test_detach_and_resume_accepts_commands() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = "test-token-detach-resume".to_string();
    let state = AppState {
        manager: SessionManager::new(),
        token: token.clone(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: oxidite_server::security::SecurityConfig::default(),
        auth: oxidite_server::auth::UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: oxidite_server::security::RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-test-1".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };

    tokio::spawn(async move {
        axum::serve(listener, create_app(state)).await.unwrap();
    });

    let url = format!("ws://{addr}/ws");
    let (mut ws1, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    ws1.send(Message::Binary(
        pack_client_msg(&ClientMsg::Hello {
            protocol_version: PROTOCOL_VERSION,
            token: token.clone(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let _ = ws1.next().await.unwrap().unwrap();

    ws1.send(Message::Binary(
        pack_client_msg(&ClientMsg::Create {
            backend: oxidite_proto::BackendSpec::LocalPty {
                shell: None,
                cwd: None,
            },
            size: oxidite_proto::TermSize { rows: 24, cols: 80 },
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let sid = match unpack_server_msg(&ws1.next().await.unwrap().unwrap().into_data()).unwrap() {
        ServerMsg::Created { session } => session,
        other => panic!("expected Created, got {other:?}"),
    };

    ws1.send(Message::Binary(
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
    let _ = ws1.next().await.unwrap().unwrap(); // Attached

    // Suspend/detach
    ws1.send(Message::Binary(
        pack_client_msg(&ClientMsg::Detach).unwrap().into(),
    ))
    .await
    .unwrap();
    drop(ws1);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    // Resume on a new WebSocket
    let (mut ws2, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    ws2.send(Message::Binary(
        pack_client_msg(&ClientMsg::Hello {
            protocol_version: PROTOCOL_VERSION,
            token,
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let _ = ws2.next().await.unwrap().unwrap();
    ws2.send(Message::Binary(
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

    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    ws2.send(Message::Binary(
        pack_client_msg(&ClientMsg::Input(b"echo RESUME_WORKS_42\r\n".to_vec()))
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();

    let mut out = Vec::new();
    for _ in 0..30 {
        if let Ok(Some(Ok(Message::Binary(data)))) =
            tokio::time::timeout(std::time::Duration::from_secs(2), ws2.next()).await
            && let Ok(ServerMsg::Output { bytes, .. }) = unpack_server_msg(&data)
        {
            out.extend_from_slice(&bytes);
            if String::from_utf8_lossy(&out).contains("RESUME_WORKS_42") {
                break;
            }
        }
    }
    assert!(
        String::from_utf8_lossy(&out).contains("RESUME_WORKS_42"),
        "expected resumed session to run commands, got {:?}",
        String::from_utf8_lossy(&out)
    );
}

#[tokio::test]
async fn test_websocket_telnet_session() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let host = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host_port = host.local_addr().unwrap().port();
    let remote = tokio::spawn(async move {
        let (mut socket, _) = host.accept().await.unwrap();
        socket.write_all(b"telnet-banner").await.unwrap();
        let mut typed = [0u8; 4];
        socket.read_exact(&mut typed).await.unwrap();
        typed
    });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = "test-token-secret-12345".to_string();
    let state = AppState {
        manager: SessionManager::new(),
        token: token.clone(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: oxidite_server::security::SecurityConfig::default(),
        auth: oxidite_server::auth::UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: oxidite_server::security::RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-test-1".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };
    tokio::spawn(async move {
        axum::serve(listener, create_app(state)).await.unwrap();
    });

    let (mut ws, _) = tokio_tungstenite::connect_async(&format!("ws://{addr}/ws"))
        .await
        .unwrap();
    for msg in [
        ClientMsg::Hello {
            protocol_version: PROTOCOL_VERSION,
            token,
        },
        ClientMsg::Create {
            backend: BackendSpec::Telnet {
                host: "127.0.0.1".into(),
                port: host_port,
            },
            size: TermSize { rows: 24, cols: 80 },
        },
    ] {
        let bytes = pack_client_msg(&msg).unwrap();
        ws.send(Message::Binary(bytes.into())).await.unwrap();
    }

    let mut created = None;
    while created.is_none() {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match unpack_server_msg(&msg.into_data()).unwrap() {
            ServerMsg::Created { session } => created = Some(session),
            ServerMsg::Error { message, .. } => panic!("{message}"),
            _ => {}
        }
    }

    for msg in [
        ClientMsg::Attach {
            session: created.unwrap(),
            last_offset: None,
            mode: AttachMode::Writer,
        },
        ClientMsg::Input(b"me\r".to_vec()),
    ] {
        let bytes = pack_client_msg(&msg).unwrap();
        ws.send(Message::Binary(bytes.into())).await.unwrap();
    }
    let typed = tokio::time::timeout(Duration::from_secs(5), remote)
        .await
        .expect("keystrokes did not reach the Telnet host")
        .unwrap();
    assert_eq!(typed, *b"me\r\0");
}

#[tokio::test]
async fn viewer_client_cannot_resize_shared_session() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = "test-viewer-resize-secret-123".to_string();
    let state = AppState {
        manager: SessionManager::new(),
        token: token.clone(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security: oxidite_server::security::SecurityConfig::default(),
        auth: oxidite_server::auth::UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: oxidite_server::security::RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-viewer-resize".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };
    tokio::spawn(async move {
        axum::serve(listener, create_app(state)).await.unwrap();
    });

    let (mut writer_ws, _) = tokio_tungstenite::connect_async(&format!("ws://{addr}/ws"))
        .await
        .unwrap();
    for msg in [
        ClientMsg::Hello {
            protocol_version: PROTOCOL_VERSION,
            token: token.clone(),
        },
        ClientMsg::Create {
            backend: BackendSpec::LocalPty {
                shell: None,
                cwd: None,
            },
            size: TermSize { rows: 24, cols: 80 },
        },
    ] {
        writer_ws
            .send(Message::Binary(pack_client_msg(&msg).unwrap().into()))
            .await
            .unwrap();
    }

    let mut session = None;
    while session.is_none() {
        let frame = tokio::time::timeout(Duration::from_secs(5), writer_ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let ServerMsg::Created { session: sid } = unpack_server_msg(&frame.into_data()).unwrap()
        {
            session = Some(sid);
        }
    }
    let sid = session.unwrap();

    let (mut viewer_ws, _) = tokio_tungstenite::connect_async(&format!("ws://{addr}/ws"))
        .await
        .unwrap();
    for msg in [
        ClientMsg::Hello {
            protocol_version: PROTOCOL_VERSION,
            token,
        },
        ClientMsg::Attach {
            session: sid,
            last_offset: None,
            mode: AttachMode::Viewer,
        },
        ClientMsg::Resize(TermSize { rows: 12, cols: 40 }),
    ] {
        viewer_ws
            .send(Message::Binary(pack_client_msg(&msg).unwrap().into()))
            .await
            .unwrap();
    }

    let mut saw_unauthorized = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(frame))) =
            tokio::time::timeout(Duration::from_millis(500), viewer_ws.next()).await
            && let Message::Binary(bin) = frame
            && let Ok(ServerMsg::Error { code, .. }) = unpack_server_msg(&bin)
            && code == oxidite_proto::ErrorCode::Unauthorized
        {
            saw_unauthorized = true;
            break;
        }
    }
    assert!(
        saw_unauthorized,
        "viewer Resize must be rejected as Unauthorized"
    );
    let _ = writer_ws
        .send(Message::Binary(
            pack_client_msg(&ClientMsg::Kill).unwrap().into(),
        ))
        .await;
}

#[tokio::test]
async fn live_shells_neovim_inline_editor_and_latency_smoke() {
    let temp_dir = std::env::temp_dir().join(format!("oxidite-live-verify-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let edit_file = temp_dir.join("inline_test.txt");
    std::fs::write(&edit_file, "before_edit\n").unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let token = "live-verify-token-secret-123".to_string();
    let mut security = oxidite_server::security::SecurityConfig::default();
    security.max_sessions_per_user = 256;
    let state = AppState {
        manager: SessionManager::new(),
        token: token.clone(),
        known_hosts: oxidite_ssh::KnownHostsStore::new(),
        security,
        auth: oxidite_server::auth::UserStore::new(),
        shares: oxidite_server::share::ShareStore::new(),
        rate_limiter: oxidite_server::security::RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: "node-live-verify".into(),
        directory: std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        devices: oxidite_server::devices::DeviceStore::default(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster: None,
    };
    tokio::spawn(async move {
        axum::serve(listener, create_app(state)).await.unwrap();
    });

    // 1. Verify every discovered shell spawns, echoes command output quickly, and cleans up cleanly.
    let profiles = oxidite_pty::detect_shell_profiles();
    assert!(!profiles.is_empty(), "expected at least one shell profile");
    let mut tested_shells = Vec::new();
    for prof in profiles.iter().filter(|p| {
        matches!(
            p.id.as_str(),
            "cmd" | "SystemPowerShell" | "pwsh" | "git-bash" | "msys2" | "bash" | "zsh" | "sh"
        )
    }) {
        let (mut ws, _) = tokio_tungstenite::connect_async(&format!("ws://{addr}/ws"))
            .await
            .unwrap();
        for msg in [
            ClientMsg::Hello {
                protocol_version: PROTOCOL_VERSION,
                token: token.clone(),
            },
            ClientMsg::Create {
                backend: BackendSpec::LocalPty {
                    shell: Some(prof.id.clone()),
                    cwd: Some(temp_dir.to_string_lossy().into_owned()),
                },
                size: TermSize { rows: 24, cols: 80 },
            },
        ] {
            ws.send(Message::Binary(pack_client_msg(&msg).unwrap().into()))
                .await
                .unwrap();
        }
        let mut sid = None;
        while sid.is_none() {
            if let Ok(Some(Ok(Message::Binary(bin)))) =
                tokio::time::timeout(Duration::from_secs(6), ws.next()).await
                && let Ok(ServerMsg::Created { session }) = unpack_server_msg(&bin)
            {
                sid = Some(session);
            }
        }
        let sid = sid.unwrap();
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

        let t0 = std::time::Instant::now();
        let marker = format!("OX_OK_{}", prof.id);
        ws.send(Message::Binary(
            pack_client_msg(&ClientMsg::Input(format!("echo {marker}\r").into_bytes()))
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
        let mut got = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        let mut acc = Vec::new();
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(Ok(Message::Binary(bin)))) =
                tokio::time::timeout(Duration::from_millis(500), ws.next()).await
                && let Ok(ServerMsg::Output { bytes, .. } | ServerMsg::Snapshot { bytes, .. }) =
                    unpack_server_msg(&bin)
            {
                acc.extend_from_slice(&bytes);
                if String::from_utf8_lossy(&acc).contains(&marker) {
                    got = true;
                    break;
                }
            }
        }
        let elapsed_ms = t0.elapsed().as_millis();
        assert!(got, "shell '{}' did not echo '{marker}'", prof.id);
        tested_shells.push(format!("{}:{}ms", prof.id, elapsed_ms));

        // On the first working shell, also verify >10 sessions can coexist on loopback (12 > old 10 cap)
        // and test inline editor REST conflict guard (`expected_content`) on that session.
        if tested_shells.len() == 1 {
            let client_http = tokio::net::TcpStream::connect(addr).await.unwrap();
            drop(client_http);
            let read_resp = send_raw_http_json(
                addr,
                "GET",
                &format!(
                    "/api/v1/fs/read?session={sid}&path={}",
                    url_encode_simple(&edit_file.to_string_lossy())
                ),
                &token,
                None,
            )
            .await;
            assert_eq!(read_resp.0, 200, "fs/read status body={}", read_resp.1);
            assert!(read_resp.1.contains("before_edit"));

            let ok_write = send_raw_http_json(
                addr,
                "POST",
                "/api/v1/fs/write",
                &token,
                Some(
                    &serde_json::json!({
                        "session": sid.to_string(),
                        "path": edit_file.to_string_lossy(),
                        "content": "after_edit\n",
                        "expected": "before_edit\n"
                    })
                    .to_string(),
                ),
            )
            .await;
            assert_eq!(ok_write.0, 204, "fs/write ok body={}", ok_write.1);

            let stale_write = send_raw_http_json(
                addr,
                "POST",
                "/api/v1/fs/write",
                &token,
                Some(
                    &serde_json::json!({
                        "session": sid.to_string(),
                        "path": edit_file.to_string_lossy(),
                        "content": "stale_overwrite\n",
                        "expected": "before_edit\n"
                    })
                    .to_string(),
                ),
            )
            .await;
            assert_eq!(
                stale_write.0, 409,
                "expected 409 conflict on stale expected"
            );

            // Also verify chunked >64 KiB paste frames deliver cleanly without dropping the WebSocket.
            let big_line = format!("# {}\r", "A".repeat(72 * 1024));
            for chunk in big_line.as_bytes().chunks(16 * 1024) {
                ws.send(Message::Binary(
                    pack_client_msg(&ClientMsg::Input(chunk.to_vec()))
                        .unwrap()
                        .into(),
                ))
                .await
                .unwrap();
            }
        }

        // Also test Neovim (`nvim`) inside the PTY if available on PATH.
        if (prof.id == "cmd" || prof.id == "git-bash")
            && std::process::Command::new("nvim")
                .arg("--version")
                .output()
                .is_ok_and(|o| o.status.success())
        {
            let nvim_out = temp_dir.join(format!("nvim_{}.txt", prof.id));
            let done_tok = format!("NVIM_EXITED_{}", prof.id);
            let cmd_line = if prof.id == "cmd" {
                format!(
                    "nvim --clean -n \"{}\" && echo NVIM_^EXITED_{}\r",
                    nvim_out.display(),
                    prof.id
                )
            } else {
                format!(
                    "nvim --clean -n '{}' && echo 'NVIM_''EXITED_{}'\r",
                    nvim_out.display().to_string().replace('\\', "/"),
                    prof.id
                )
            };
            ws.send(Message::Binary(
                pack_client_msg(&ClientMsg::Input(cmd_line.into_bytes()))
                    .unwrap()
                    .into(),
            ))
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(800)).await;
            ws.send(Message::Binary(
                pack_client_msg(&ClientMsg::Input(b"ihello_nvim\x1b:wq\r".to_vec()))
                    .unwrap()
                    .into(),
            ))
            .await
            .unwrap();
            let mut nvim_done = false;
            let nv_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            let mut nv_acc = Vec::new();
            while tokio::time::Instant::now() < nv_deadline {
                if let Ok(Some(Ok(Message::Binary(bin)))) =
                    tokio::time::timeout(Duration::from_millis(400), ws.next()).await
                    && let Ok(ServerMsg::Output { bytes, .. }) = unpack_server_msg(&bin)
                {
                    nv_acc.extend_from_slice(&bytes);
                    if String::from_utf8_lossy(&nv_acc).contains(&done_tok) {
                        nvim_done = true;
                        break;
                    }
                }
            }
            assert!(
                nvim_done,
                "Neovim did not exit cleanly in {}; tail={:?}",
                prof.id,
                String::from_utf8_lossy(&nv_acc[nv_acc.len().saturating_sub(240)..])
            );
            let saved = std::fs::read_to_string(&nvim_out).unwrap_or_default();
            assert!(
                saved.contains("hello_nvim"),
                "Neovim file missing content in {}: {saved:?}",
                prof.id
            );
        }

        let _ = ws
            .send(Message::Binary(
                pack_client_msg(&ClientMsg::Kill).unwrap().into(),
            ))
            .await;
    }

    // Verify 12 simultaneous split-pane sessions can be created under the raised loopback limit.
    let mut split_sockets = Vec::new();
    for i in 0..12 {
        let (mut ws, _) = tokio_tungstenite::connect_async(&format!("ws://{addr}/ws"))
            .await
            .unwrap();
        for msg in [
            ClientMsg::Hello {
                protocol_version: PROTOCOL_VERSION,
                token: token.clone(),
            },
            ClientMsg::Create {
                backend: BackendSpec::LocalPty {
                    shell: None,
                    cwd: None,
                },
                size: TermSize { rows: 24, cols: 80 },
            },
        ] {
            ws.send(Message::Binary(pack_client_msg(&msg).unwrap().into()))
                .await
                .unwrap();
        }
        let mut created = false;
        while let Ok(Some(Ok(Message::Binary(bin)))) =
            tokio::time::timeout(Duration::from_secs(6), ws.next()).await
        {
            match unpack_server_msg(&bin).unwrap() {
                ServerMsg::Created { .. } => {
                    created = true;
                    break;
                }
                ServerMsg::Error { message, .. } => panic!("session #{i} failed: {message}"),
                _ => {}
            }
        }
        assert!(created, "split session #{i} did not create");
        split_sockets.push(ws);
    }
    for mut ws in split_sockets {
        let _ = ws
            .send(Message::Binary(
                pack_client_msg(&ClientMsg::Kill).unwrap().into(),
            ))
            .await;
    }

    eprintln!("LIVE_SHELLS_VERIFIED={tested_shells:?}");
    let _ = std::fs::remove_dir_all(&temp_dir);
}

fn url_encode_simple(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

async fn send_raw_http_json(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&str>,
) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let payload = body.unwrap_or("");
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n"
    );
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    }
    req.push_str("\r\n");
    req.push_str(payload);
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf).into_owned();
    let (head, body_txt) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let code = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (code, body_txt.to_string())
}
