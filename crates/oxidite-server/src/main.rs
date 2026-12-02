use anyhow::Result;
use oxidite_server::auth::UserStore;
use oxidite_server::security::{RateLimiter, SecurityConfig};
use oxidite_server::share::ShareStore;
use oxidite_server::{AppState, create_app};
use oxidite_session::manager::SessionManager;
use std::net::SocketAddr;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[tokio::main]
async fn main() -> Result<()> {
    let default_log_dir = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(|h| format!("{h}\\.oxidite\\logs"))
        .unwrap_or_else(|_| "logs".to_string());
    let log_dir = std::env::var("OXIDITE_LOG_DIR").unwrap_or(default_log_dir);
    let _ = std::fs::create_dir_all(&log_dir);
    let (file_layer, _log_guard) = match tracing_appender::rolling::RollingFileAppender::builder()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("oxidited.log")
        .build(&log_dir)
    {
        Ok(appender) => {
            let (non_blocking, guard) = tracing_appender::non_blocking(appender);
            let layer = tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(non_blocking);
            (Some(layer), Some(guard))
        }
        Err(err) => {
            eprintln!("Warning: file logging disabled for {log_dir}: {err}");
            (None, None)
        }
    };

    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(file_layer)
        .init();

    let token = std::env::var("OXIDITE_TOKEN").unwrap_or_else(|_| {
        let generated_token = uuid::Uuid::new_v4().to_string();
        println!("Generated gateway access token: {generated_token}");
        generated_token
    });

    let static_dir = std::env::var("OXIDITE_WEB_DIR").unwrap_or_else(|_| "web/dist".into());
    let node_id = std::env::var("OXIDITE_NODE_ID")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "node-gateway-1".into());

    // Multi-node mode: with OXIDITE_DATABASE_URL, device auth and the session directory live in one
    // shared Postgres. Without it, single-node mode needs no external services (SQLite + in-memory
    // directory). A configured-but-unreachable database is a startup error, never a silent fallback.
    let database_url = std::env::var("OXIDITE_DATABASE_URL")
        .ok()
        .or_else(|| std::env::var("OXIDITE_DIRECTORY_URL").ok())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let (devices, directory): (
        oxidite_server::devices::DeviceStore,
        std::sync::Arc<dyn oxidite_directory::SessionDirectory>,
    ) = if let Some(url) = database_url {
        let pool = connect_postgres_with_retry(&url).await?;
        let devices = oxidite_server::devices::DeviceStore::from_pg_pool(pool.clone())
            .await
            .map_err(|e| anyhow::anyhow!("failed to initialize Postgres device store: {e}"))?;
        let directory = oxidite_directory::PostgresDirectory::from_pool(pool)
            .await
            .map_err(|e| anyhow::anyhow!("failed to initialize Postgres session directory: {e}"))?;
        if let Some(pg_pool) = devices.pg_pool() {
            oxidite_server::cluster_adoption::ensure_migrated(pg_pool)
                .await
                .map_err(|e| anyhow::anyhow!("failed to migrate cluster adoption schema: {e}"))?;
        }
        tracing::info!(node_id = %node_id, "Using shared Postgres for device auth and session directory");
        (devices, std::sync::Arc::new(directory))
    } else {
        let db_path = std::env::var("OXIDITE_DB_PATH").unwrap_or_else(|_| "oxidite.db".into());
        let devices = match oxidite_server::devices::DeviceStore::open(&db_path).await {
            Ok(store) => store,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    path = %db_path,
                    "Failed to open SQLite device store; using ephemeral in-memory store (paired devices will not survive restarts)"
                );
                oxidite_server::devices::DeviceStore::default()
            }
        };
        (
            devices,
            std::sync::Arc::new(oxidite_directory::InMemoryDirectory::new()),
        )
    };
    devices.register_bootstrap_grant(&token, "admin").await;

    let known_hosts_path =
        std::env::var("OXIDITE_KNOWN_HOSTS").unwrap_or_else(|_| "oxidite_known_hosts".into());
    let known_hosts = oxidite_ssh::KnownHostsStore::open(&known_hosts_path);

    let host = std::env::var("OXIDITE_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let ip: std::net::IpAddr = host.parse()?;
    let port = std::env::var("OXIDITE_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(3030);
    let addr = SocketAddr::new(ip, port);

    let mut security = SecurityConfig {
        bind_addr: Some(addr),
        ..Default::default()
    };
    if let Ok(origins) = std::env::var("OXIDITE_ALLOWED_ORIGINS") {
        security.allowed_origins.extend(
            origins
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from),
        );
    }
    if let Ok(allow_local) = std::env::var("OXIDITE_ALLOW_LOCAL_PTY") {
        security.allow_non_loopback_pty = matches!(
            allow_local.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        );
    }
    if let Ok(roots) = std::env::var("OXIDITE_WORKSPACE_ROOTS") {
        security.workspace_roots = std::env::split_paths(&roots)
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
    }
    if let Ok(def_cwd) = std::env::var("OXIDITE_DEFAULT_CWD")
        && !def_cwd.trim().is_empty()
    {
        security.default_cwd = Some(std::path::PathBuf::from(def_cwd.trim()));
    }
    if let Ok(ssh_dir) = std::env::var("OXIDITE_SSH_KEY_DIR")
        && !ssh_dir.trim().is_empty()
    {
        security.ssh_key_dir = Some(std::path::PathBuf::from(ssh_dir.trim()));
    }
    if security.allow_non_loopback_pty
        && security.is_non_loopback()
        && security.workspace_roots.is_empty()
    {
        tracing::warn!(
            "OXIDITE_ALLOW_LOCAL_PTY is enabled on a non-loopback bind without OXIDITE_WORKSPACE_ROOTS confinement"
        );
    }

    let tls_cert = std::env::var("OXIDITE_TLS_CERT")
        .ok()
        .filter(|s| !s.is_empty());
    let tls_key = std::env::var("OXIDITE_TLS_KEY")
        .ok()
        .filter(|s| !s.is_empty());
    if oxidite_server::tls::requires_tls(&addr) && (tls_cert.is_none() || tls_key.is_none()) {
        anyhow::bail!(
            "Refusing to bind non-loopback address {addr} without TLS. Set OXIDITE_TLS_CERT and OXIDITE_TLS_KEY."
        );
    }
    if tls_cert.is_some() != tls_key.is_some() {
        anyhow::bail!("Both OXIDITE_TLS_CERT and OXIDITE_TLS_KEY must be set together.");
    }

    let tls_config = match (tls_cert.as_deref(), tls_key.as_deref()) {
        (Some(cert), Some(key)) => Some(oxidite_server::tls::load_tls_config_from_pem(
            std::path::Path::new(cert),
            std::path::Path::new(key),
        )?),
        _ => None,
    };

    let idle_suspend_secs = std::env::var("OXIDITE_IDLE_SUSPEND_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(6 * 3600);
    let manager =
        SessionManager::new().with_idle_timeout(std::time::Duration::from_secs(idle_suspend_secs));

    // Optional cross-node routing (OXIDITE_CLUSTER_TOKEN / OXIDITE_PEERS / OXIDITE_PEER_CA). Unset keeps
    // the gateway single-node.
    let cluster =
        oxidite_server::cluster::ClusterConfig::from_env(&node_id)?.map(std::sync::Arc::new);
    if let Some(cluster) = &cluster {
        tracing::info!(node_id = %node_id, peers = ?cluster.peer_nodes(), "Cross-node session routing enabled");
    }

    let state = AppState {
        manager,
        token,
        static_dir,
        known_hosts,
        security,
        auth: UserStore::new(),
        shares: ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: oxidite_server::metrics::MetricsCollector::new(),
        node_id: node_id.clone(),
        directory: directory.clone(),
        devices: devices.clone(),
        device_connections: oxidite_server::device_connections::DeviceConnectionRegistry::default(),
        cluster,
    };

    let lease_keeper = oxidite_server::lease_keeper::spawn(
        state.manager.clone(),
        directory,
        node_id.clone(),
        oxidite_server::lease_keeper::SESSION_LEASE_TTL,
    );

    let adoption_stop = std::sync::Arc::new(tokio::sync::Notify::new());
    let adoption_task = if let Some(pg_pool) = devices.pg_pool().cloned() {
        let hb_node = node_id.clone();
        let stop_rx = adoption_stop.clone();
        let peer_url = std::env::var("OXIDITE_SELF_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("http://{addr}"));
        Some(tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(
                oxidite_server::cluster_adoption::DEFAULT_NODE_HEARTBEAT_SECS,
            ));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = stop_rx.notified() => break,
                    _ = tick.tick() => {
                        let _ = oxidite_server::cluster_adoption::heartbeat_node(
                            &pg_pool,
                            &hb_node,
                            &peer_url,
                            env!("CARGO_PKG_VERSION"),
                        )
                        .await;
                        let _ = oxidite_server::cluster_adoption::reap_dead_non_adoptable_sessions(&pg_pool).await;
                        let _ = oxidite_server::cluster_adoption::find_orphaned_adoptable_batch(&pg_pool, 10).await;
                    }
                }
            }
        }))
    } else {
        None
    };

    let app = create_app(state);
    let listener = tokio::net::TcpListener::bind(addr).await?;

    if let Some(cfg) = tls_config {
        tracing::info!("Oxidite session gateway listening on https://{addr}");
        serve_tls(listener, cfg, app).await?;
    } else {
        tracing::info!("Oxidite session gateway listening on http://{addr}");
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    }

    adoption_stop.notify_one();
    if let Some(h) = adoption_task {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), h).await;
    }
    lease_keeper.shutdown().await;
    devices.checkpoint_wal().await;
    Ok(())
}

/// Resolves on Ctrl-C, or on SIGTERM (what `docker stop` and process managers send).
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// Error text that is safe to log: configuration errors come from parsing `OXIDITE_DATABASE_URL`, which
/// carries the database password, so they are reported without detail.
fn describe_pg_error(err: &sqlx::Error) -> String {
    match err {
        sqlx::Error::Configuration(_) => "invalid OXIDITE_DATABASE_URL".to_string(),
        other => other.to_string(),
    }
}

/// Connects to Postgres, retrying with capped exponential backoff so gateways started alongside the
/// database (docker compose) do not die on boot ordering. Gives up after a bounded number of attempts.
async fn connect_postgres_with_retry(url: &str) -> Result<sqlx::PgPool> {
    const ATTEMPTS: u32 = 12;
    let mut delay = std::time::Duration::from_millis(500);
    for attempt in 1..=ATTEMPTS {
        match sqlx::postgres::PgPoolOptions::new()
            .max_connections(8)
            .acquire_timeout(std::time::Duration::from_secs(5))
            .connect(url)
            .await
        {
            Ok(pool) => return Ok(pool),
            Err(err) if attempt == ATTEMPTS => {
                anyhow::bail!(
                    "could not connect to Postgres after {ATTEMPTS} attempts: {}",
                    describe_pg_error(&err)
                )
            }
            Err(err) => {
                tracing::warn!(attempt, error = %describe_pg_error(&err), "Postgres not ready yet; retrying");
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(std::time::Duration::from_secs(5));
            }
        }
    }
    unreachable!("loop returns or bails on the last attempt")
}

async fn serve_tls(
    listener: tokio::net::TcpListener,
    tls_config: std::sync::Arc<tokio_rustls::rustls::ServerConfig>,
    app: axum::Router,
) -> Result<()> {
    use hyper::body::Incoming;
    use hyper::server::conn::http1;
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;
    use tower::ServiceExt;

    let acceptor = tokio_rustls::TlsAcceptor::from(tls_config);
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            accept_res = listener.accept() => {
                let (tcp_stream, peer_addr) = accept_res?;
                let acceptor = acceptor.clone();
                let app = app.clone();
                tokio::spawn(async move {
                    let Ok(tls_stream) = acceptor.accept(tcp_stream).await else {
                        return;
                    };
                    let io = TokioIo::new(tls_stream);
                    let service = service_fn(move |req: hyper::Request<Incoming>| {
                        let svc = app.clone();
                        let mut mapped = req.map(axum::body::Body::new);
                        mapped
                            .extensions_mut()
                            .insert(axum::extract::ConnectInfo(peer_addr));
                        async move { svc.oneshot(mapped).await }
                    });
                    if let Err(err) = http1::Builder::new()
                        .serve_connection(io, service)
                        .with_upgrades()
                        .await
                    {
                        tracing::debug!(error = %err, "HTTPS connection closed");
                    }
                });
            }
        }
    }
    Ok(())
}
