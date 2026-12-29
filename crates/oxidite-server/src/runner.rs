//! Reusable gateway runner shared between the `oxidited` daemon and desktop launchers.

use anyhow::Result;
use rand::RngCore;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Notify, oneshot};

use crate::auth::UserStore;
use crate::security::{RateLimiter, SecurityConfig};
use crate::share::ShareStore;
use crate::{AppState, create_app};
use oxidite_session::manager::SessionManager;

/// Running in-process gateway handle returned by [`start_from_env`].
pub struct RunningGateway {
    pub addr: SocketAddr,
    pub token: String,
    pub node_id: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl RunningGateway {
    /// Signals graceful server shutdown and waits briefly for cleanup (WAL checkpoint + leases).
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), task).await;
        }
    }

    /// Waits until either an OS shutdown signal arrives or `/api/admin/shutdown` stops the gateway task.
    pub async fn wait_for_signal_and_shutdown(mut self) {
        let mut task = self.task.take();
        tokio::select! {
            _ = shutdown_signal() => {
                self.task = task;
                self.shutdown().await;
            }
            _ = async {
                if let Some(ref mut t) = task {
                    let _ = t.await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
}

/// Starts the Oxidite session gateway using standard `OXIDITE_*` environment variables.
///
/// When `bind_override` is `Some`, binds that address instead of `OXIDITE_HOST`/`OXIDITE_PORT`.
fn default_oxidite_dir() -> PathBuf {
    std::env::var("OXIDITE_DATA_DIR")
        .ok()
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .ok_or(std::env::VarError::NotPresent)
        .or_else(|_| {
            std::env::var("USERPROFILE")
                .or_else(|_| std::env::var("HOME"))
                .map(|h| Path::new(&h).join(".oxidite"))
        })
        .inspect(|dir| {
            let _ = std::fs::create_dir_all(dir);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            }
        })
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn default_token_file_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("OXIDITE_TOKEN_FILE")
        && !explicit.trim().is_empty()
    {
        return PathBuf::from(explicit.trim());
    }
    default_oxidite_dir().join("gateway.token")
}

fn generate_csprng_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let mut out = String::with_capacity(4 + 64);
    out.push_str("oxg_");
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Returns the resolved Windows principal (`DOMAIN\USER` or `USER`) for NTFS ACL scoping.
#[cfg(windows)]
fn current_windows_principal() -> Option<String> {
    let user = std::env::var("USERNAME").ok()?.trim().to_string();
    if user.is_empty() {
        return None;
    }
    match std::env::var("USERDOMAIN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        Some(dom) => Some(format!("{dom}\\{user}")),
        None => Some(user),
    }
}

fn restrict_token_file_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // Grant Full Control (F) strictly to the current user (includes Read, Write, Delete, Rename)
        // so the owner can rotate or replace gateway.token without NTFS Access Denied lockouts.
        if let Some(principal) = current_windows_principal() {
            let grant = format!("{principal}:(F)");
            let _ = std::process::Command::new("icacls.exe")
                .args([
                    path.to_string_lossy().as_ref(),
                    "/inheritance:r",
                    "/grant:r",
                    &grant,
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
}

/// Loads `KEY=VALUE` pairs from a `.env` file without overwriting existing process environment variables.
/// Returns the number of variables applied.
pub fn load_dotenv_file(path: &Path) -> usize {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return 0;
    };
    let mut loaded = 0usize;
    for raw_line in contents.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let line = trimmed
            .strip_prefix("export ")
            .map(str::trim)
            .unwrap_or(trimmed);
        let Some((raw_key, raw_val)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            continue;
        }
        if std::env::var_os(key).is_some() {
            continue;
        }
        let mut val = raw_val.trim();
        if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            val = &val[1..val.len() - 1];
        } else if let Some((before_comment, _)) = val.split_once(" #") {
            val = before_comment.trim_end();
        }
        // Called once at CLI startup before spawning Tokio worker threads.
        unsafe {
            std::env::set_var(key, val);
        }
        loaded += 1;
    }
    loaded
}

/// Loads `~/.oxidite/.env` by default (never silently loading an untrusted `./.env` from the
/// current working directory unless `OXIDITE_LOAD_LOCAL_DOTENV=1` is explicitly set).
pub fn load_dotenv_from_default_locations() {
    let home_env = default_oxidite_dir().join(".env");
    let _ = load_dotenv_file(&home_env);
    if matches!(
        std::env::var("OXIDITE_LOAD_LOCAL_DOTENV")
            .as_deref()
            .map(str::trim),
        Ok("1" | "true" | "TRUE")
    ) {
        let _ = load_dotenv_file(Path::new(".env"));
    }
}

/// Resolves the active persisted gateway token path (`OXIDITE_TOKEN_FILE` or `~/.oxidite/gateway.token`).
pub fn resolved_token_file_path() -> PathBuf {
    default_token_file_path()
}

/// Detects the active private Tailscale Serve HTTPS URL (`https://<machine>.ts.net`),
/// checking `OXIDITE_ALLOWED_ORIGINS` first and falling back to `tailscale serve status --json`.
pub fn detect_tailscale_remote_url() -> Option<String> {
    if let Ok(raw) = std::env::var("OXIDITE_ALLOWED_ORIGINS") {
        for part in raw.split(',') {
            let candidate = part.trim().trim_end_matches('/');
            if candidate.starts_with("https://") && candidate.ends_with(".ts.net") {
                return Some(candidate.to_string());
            }
        }
    }

    let mut cmd = std::process::Command::new("tailscale");
    cmd.args(["serve", "status", "--json"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .env_remove("OXIDITE_TOKEN")
        .env_remove("OXIDITE_CLUSTER_TOKEN");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let web = val.get("Web")?.as_object()?;
    for (host_port, _) in web {
        let host = host_port
            .split(':')
            .next()
            .unwrap_or(host_port)
            .trim_end_matches('.');
        if host.ends_with(".ts.net") {
            return Some(format!("https://{host}"));
        }
    }
    None
}

/// Loads the persisted gateway master token from `path`, or atomically generates and persists
/// a new 256-bit CSPRNG token (`oxg_<64 hex>`) with owner-only permissions.
/// Returns `(token, newly_created)`.
pub fn load_or_create_persisted_token(path: &Path) -> Result<(String, bool)> {
    if let Ok(raw) = std::fs::read_to_string(path) {
        let existing = raw.trim();
        if existing.len() >= 16 && !existing.chars().any(char::is_control) {
            return Ok((existing.to_string(), false));
        }
    }

    // `write_token_atomically` creates any missing parent directories with mode 0700.
    let generated = generate_csprng_token();
    write_token_atomically(path, &generated)?;
    Ok((generated, true))
}

fn write_token_atomically(path: &Path, token: &str) -> Result<()> {
    use std::io::Write as _;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        // Only directories created here get 0700; an existing parent (for example a shared
        // `/tmp` or `/etc/oxidite`) keeps its mode. The token file itself is created 0600.
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(parent)?;
    }
    let tmp_name = format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("gateway.token"),
        uuid::Uuid::new_v4()
    );
    let tmp_path = path.with_file_name(tmp_name);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp_path)?;
    file.write_all(format!("{token}\n").as_bytes())?;
    drop(file);
    restrict_token_file_permissions(&tmp_path);
    // Ensure any pre-existing target file has owner Full Control so atomic replace never fails.
    if path.exists() {
        restrict_token_file_permissions(path);
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    restrict_token_file_permissions(path);
    Ok(())
}

/// Atomically rotates the persisted gateway master token in `path` with a fresh 256-bit CSPRNG token.
/// Previously paired `od1.` devices remain valid because they authenticate against the device database.
pub fn rotate_persisted_token(path: &Path) -> Result<String> {
    let generated = generate_csprng_token();
    write_token_atomically(path, &generated)?;
    Ok(generated)
}

pub async fn start_from_env(bind_override: Option<SocketAddr>) -> Result<RunningGateway> {
    let (token, loaded_existing_token_file) = match std::env::var("OXIDITE_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        Some(explicit) => (explicit, false),
        None => {
            let token_path = default_token_file_path();
            let loaded_res = tokio::task::spawn_blocking(move || {
                (
                    token_path.clone(),
                    load_or_create_persisted_token(&token_path),
                )
            })
            .await
            .map_err(|e| anyhow::anyhow!("token persistence worker panicked: {e}"))?;
            match loaded_res {
                (token_path, Ok((tok, true))) => {
                    println!(
                        "Generated persistent gateway access token (saved to {}): {tok}",
                        token_path.display()
                    );
                    (tok, false)
                }
                (token_path, Ok((tok, false))) => {
                    println!(
                        "Loaded persistent gateway access token from {} (paired devices stay valid across restarts)",
                        token_path.display()
                    );
                    (tok, true)
                }
                (token_path, Err(err)) => {
                    tracing::warn!(
                        error = %err,
                        path = %token_path.display(),
                        "Could not persist gateway token file; falling back to ephemeral session token"
                    );
                    let generated_token = generate_csprng_token();
                    println!("Generated gateway access token: {generated_token}");
                    (generated_token, false)
                }
            }
        }
    };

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
        crate::devices::DeviceStore,
        Arc<dyn oxidite_directory::SessionDirectory>,
    ) = if let Some(url) = database_url {
        let pool = connect_postgres_with_retry(&url).await?;
        let devices = crate::devices::DeviceStore::from_pg_pool(pool.clone())
            .await
            .map_err(|e| anyhow::anyhow!("failed to initialize Postgres device store: {e}"))?;
        let directory = oxidite_directory::PostgresDirectory::from_pool(pool)
            .await
            .map_err(|e| anyhow::anyhow!("failed to initialize Postgres session directory: {e}"))?;
        if let Some(pg_pool) = devices.pg_pool() {
            crate::cluster_adoption::ensure_migrated(pg_pool)
                .await
                .map_err(|e| anyhow::anyhow!("failed to migrate cluster adoption schema: {e}"))?;
        }
        tracing::info!(node_id = %node_id, "Using shared Postgres for device auth and session directory");
        (devices, Arc::new(directory))
    } else {
        let explicit_db = std::env::var("OXIDITE_DB_PATH")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let db_path = explicit_db.clone().unwrap_or_else(|| {
            default_oxidite_dir()
                .join("oxidite.db")
                .to_string_lossy()
                .into_owned()
        });
        let devices = match crate::devices::DeviceStore::open(&db_path).await {
            Ok(store) => {
                tracing::info!(path = %db_path, "Opened durable SQLite device store");
                store
            }
            Err(err) if explicit_db.is_some() => {
                anyhow::bail!("failed to open configured OXIDITE_DB_PATH '{db_path}': {err}");
            }
            Err(err) => {
                tracing::error!(
                    error = %err,
                    path = %db_path,
                    "Failed to open SQLite device store; using ephemeral in-memory store (paired devices will NOT survive restarts)"
                );
                crate::devices::DeviceStore::default()
            }
        };
        (
            devices,
            Arc::new(oxidite_directory::InMemoryDirectory::new()),
        )
    };
    devices.register_bootstrap_grant(&token, "admin").await;
    if loaded_existing_token_file && let Ok(0) = devices.count_active_devices().await {
        println!(
            "No active paired devices found. Run `oxidited token` to display the bootstrap token for first-time pairing."
        );
    }

    let known_hosts_path = std::env::var("OXIDITE_KNOWN_HOSTS")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            default_oxidite_dir()
                .join("known_hosts")
                .to_string_lossy()
                .into_owned()
        });
    let known_hosts = oxidite_ssh::KnownHostsStore::open(&known_hosts_path);

    let addr = match bind_override {
        Some(explicit) => explicit,
        None => {
            let host = std::env::var("OXIDITE_HOST").unwrap_or_else(|_| "127.0.0.1".into());
            let ip: std::net::IpAddr = host.parse()?;
            let port = std::env::var("OXIDITE_PORT")
                .ok()
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(3030);
            SocketAddr::new(ip, port)
        }
    };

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
    let disable_auto_ts = std::env::var("OXIDITE_DISABLE_AUTO_TAILSCALE_ORIGIN")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    let detected_tailscale_url = if disable_auto_ts {
        None
    } else {
        tokio::task::spawn_blocking(detect_tailscale_remote_url)
            .await
            .ok()
            .flatten()
    };
    if let Some(ref ts_url) = detected_tailscale_url {
        let already_present = security
            .allowed_origins
            .iter()
            .any(|o| o.trim().trim_end_matches('/').eq_ignore_ascii_case(ts_url));
        if !already_present {
            security.allowed_origins.push(ts_url.clone());
        }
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
    if let Ok(max_sess) = std::env::var("OXIDITE_MAX_SESSIONS_PER_USER")
        && let Ok(parsed) = max_sess.trim().parse::<usize>()
        && parsed >= 1
    {
        security.max_sessions_per_user = parsed.clamp(1, 4096);
    } else if !security.is_non_loopback() {
        // Loopback desktop usage permits unconstrained split panes and tabs cleanly.
        security.max_sessions_per_user = 256;
    }
    if security.is_non_loopback() && security.workspace_roots.is_empty() {
        tracing::warn!(
            "Gateway bound to non-loopback address without OXIDITE_WORKSPACE_ROOTS confinement; set OXIDITE_WORKSPACE_ROOTS to restrict host filesystem and Git access"
        );
    }

    let tls_cert = std::env::var("OXIDITE_TLS_CERT")
        .ok()
        .filter(|s| !s.is_empty());
    let tls_key = std::env::var("OXIDITE_TLS_KEY")
        .ok()
        .filter(|s| !s.is_empty());
    if crate::tls::requires_tls(&addr) && (tls_cert.is_none() || tls_key.is_none()) {
        anyhow::bail!(
            "Refusing to bind non-loopback address {addr} without TLS. Set OXIDITE_TLS_CERT and OXIDITE_TLS_KEY."
        );
    }
    if tls_cert.is_some() != tls_key.is_some() {
        anyhow::bail!("Both OXIDITE_TLS_CERT and OXIDITE_TLS_KEY must be set together.");
    }

    let tls_config = match (tls_cert.as_deref(), tls_key.as_deref()) {
        (Some(cert), Some(key)) => Some(crate::tls::load_tls_config_from_pem(
            std::path::Path::new(cert),
            std::path::Path::new(key),
        )?),
        _ => None,
    };

    let auth = UserStore::new();
    let idle_suspend_secs = std::env::var("OXIDITE_IDLE_SUSPEND_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(6 * 3600);
    let manager = SessionManager::new()
        .with_idle_timeout(std::time::Duration::from_secs(idle_suspend_secs))
        .with_on_session_exit({
            let auth = auth.clone();
            let pg_pool = devices.pg_pool().cloned();
            let exit_node_id = node_id.clone();
            Arc::new(move |sid| {
                auth.remove_session_owner(sid);
                if let Some(pool) = pg_pool.clone()
                    && let Ok(rt) = tokio::runtime::Handle::try_current()
                {
                    let node = exit_node_id.clone();
                    rt.spawn(async move {
                        let _ = crate::cluster_adoption::mark_session_exited(
                            &pool,
                            &sid.to_string(),
                            &node,
                        )
                        .await;
                    });
                }
            })
        });

    let cluster = crate::cluster::ClusterConfig::from_env(&node_id)?.map(Arc::new);
    if let Some(cluster) = &cluster {
        tracing::info!(node_id = %node_id, peers = ?cluster.peer_nodes(), "Cross-node session routing enabled");
    }

    let state = AppState {
        manager,
        token: token.clone(),
        known_hosts,
        security,
        auth,
        shares: ShareStore::new(),
        rate_limiter: RateLimiter::new(),
        metrics: crate::metrics::MetricsCollector::new(),
        node_id: node_id.clone(),
        directory: directory.clone(),
        devices: devices.clone(),
        device_connections: crate::device_connections::DeviceConnectionRegistry::default(),
        cluster,
    };

    let lease_keeper = crate::lease_keeper::spawn(
        state.manager.clone(),
        directory,
        node_id.clone(),
        crate::lease_keeper::SESSION_LEASE_TTL,
    );

    let adoption_stop = Arc::new(Notify::new());
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound_addr = listener.local_addr()?;

    let adoption_task = if let Some(pg_pool) = devices.pg_pool().cloned() {
        let hb_node = node_id.clone();
        let hb_manager = state.manager.clone();
        let stop_rx = adoption_stop.clone();
        let peer_url = std::env::var("OXIDITE_SELF_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("http://{bound_addr}"));
        Some(tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(
                crate::cluster_adoption::DEFAULT_NODE_HEARTBEAT_SECS,
            ));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = stop_rx.notified() => break,
                    _ = tick.tick() => {
                        let _ = crate::cluster_adoption::heartbeat_node(
                            &pg_pool,
                            &hb_node,
                            &peer_url,
                            env!("CARGO_PKG_VERSION"),
                        )
                        .await;
                        let live_ids: Vec<String> = hb_manager
                            .list()
                            .into_iter()
                            .map(|id| id.to_string())
                            .collect();
                        let _ = crate::cluster_adoption::renew_node_sessions(
                            &pg_pool,
                            &hb_node,
                            &live_ids,
                        )
                        .await;
                        let _ = crate::cluster_adoption::reap_dead_non_adoptable_sessions(&pg_pool).await;
                        if let Ok(orphans) =
                            crate::cluster_adoption::find_orphaned_adoptable_batch(&pg_pool, 10).await
                            && !orphans.is_empty()
                        {
                            tracing::info!(
                                count = orphans.len(),
                                "orphaned adoptable SSH+tmux sessions available for lazy attach"
                            );
                        }
                    }
                }
            }
        }))
    } else {
        None
    };

    let app = create_app(state);
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    let task = tokio::spawn(async move {
        let admin_shutdown = crate::graceful_shutdown_notify().clone();
        let (merged_tx, merged_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            tokio::select! {
                _ = shutdown_rx => { crate::trigger_graceful_shutdown(); }
                _ = admin_shutdown.notified() => { crate::trigger_graceful_shutdown(); }
            }
            let _ = merged_tx.send(());
        });

        if let Some(ts_url) = detected_tailscale_url {
            println!("Remote URL (Private Tailscale HTTPS): {ts_url}");
        }
        if let Some(cfg) = tls_config {
            tracing::info!("Oxidite session gateway listening on https://{bound_addr}");
            if let Err(err) = serve_tls(listener, cfg, app, merged_rx).await {
                tracing::error!(error = %err, "HTTPS gateway server stopped with error");
            }
        } else {
            tracing::info!("Oxidite session gateway listening on http://{bound_addr}");
            if let Err(err) = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = merged_rx.await;
            })
            .await
            {
                tracing::error!(error = %err, "HTTP gateway server stopped with error");
            }
        }

        adoption_stop.notify_one();
        if let Some(h) = adoption_task {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), h).await;
        }
        lease_keeper.shutdown().await;
        devices.checkpoint_wal().await;
    });

    Ok(RunningGateway {
        addr: bound_addr,
        token,
        node_id,
        shutdown_tx: Some(shutdown_tx),
        task: Some(task),
    })
}

/// Runs the CLI gateway until Ctrl-C / SIGTERM.
pub async fn run_cli_from_env() -> Result<()> {
    let gw = start_from_env(None).await?;
    gw.wait_for_signal_and_shutdown().await;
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
    tls_config: Arc<tokio_rustls::rustls::ServerConfig>,
    app: axum::Router,
    mut shutdown_rx: oneshot::Receiver<()>,
) -> Result<()> {
    use hyper::body::Incoming;
    use hyper::server::conn::http1;
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;
    use tower::ServiceExt;

    const TLS_HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
    const MAX_CONCURRENT_TLS_HANDSHAKES: usize = 128;

    let acceptor = tokio_rustls::TlsAcceptor::from(tls_config);
    let handshake_slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_TLS_HANDSHAKES));

    loop {
        tokio::select! {
            _ = &mut shutdown_rx => break,
            accept_res = listener.accept() => {
                let (tcp_stream, peer_addr) = accept_res?;
                let Ok(permit) = Arc::clone(&handshake_slots).try_acquire_owned() else {
                    tracing::warn!(%peer_addr, "dropping TLS connection: too many concurrent handshakes");
                    drop(tcp_stream);
                    continue;
                };
                let _ = tcp_stream.set_nodelay(true);
                let acceptor = acceptor.clone();
                let app = app.clone();
                tokio::spawn(async move {
                    let tls_stream = match tokio::time::timeout(
                        TLS_HANDSHAKE_TIMEOUT,
                        acceptor.accept(tcp_stream),
                    )
                    .await
                    {
                        Ok(Ok(stream)) => stream,
                        Ok(Err(_)) | Err(_) => return,
                    };
                    drop(permit);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_gateway_token_survives_restarts_and_regenerates_if_corrupt() {
        let dir = std::env::temp_dir().join(format!("oxidite_tok_test_{}", uuid::Uuid::new_v4()));
        let tok_path = dir.join("gateway.token");

        let (first, created1) = load_or_create_persisted_token(&tok_path).unwrap();
        assert!(created1);
        assert!(first.starts_with("oxg_"));
        assert_eq!(first.len(), 68);

        // Simulated reboot: must return exact same token
        let (second, created2) = load_or_create_persisted_token(&tok_path).unwrap();
        assert!(!created2);
        assert_eq!(first, second);

        // Corrupt/too-short file regenerates a fresh CSPRNG token cleanly
        std::fs::write(&tok_path, "short").unwrap();
        let (third, created3) = load_or_create_persisted_token(&tok_path).unwrap();
        assert!(created3);
        assert_ne!(third, first);
        assert_eq!(third.len(), 68);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn token_file_creation_does_not_change_existing_parent_directory_mode() {
        use std::os::unix::fs::PermissionsExt;
        let shared = std::env::temp_dir().join(format!("oxidite_shared_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).unwrap();

        let tok_path = shared.join("gateway.token");
        load_or_create_persisted_token(&tok_path).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode(&shared), 0o755, "existing parent must keep its mode");
        assert_eq!(mode(&tok_path), 0o600);

        // A directory created for the token is private.
        let nested = shared.join("new").join("gateway.token");
        load_or_create_persisted_token(&nested).unwrap();
        assert_eq!(mode(nested.parent().unwrap()), 0o700);

        let _ = std::fs::remove_dir_all(&shared);
    }

    #[test]
    fn rotate_persisted_token_replaces_existing_file_cleanly() {
        let dir = std::env::temp_dir().join(format!("oxidite_rot_test_{}", uuid::Uuid::new_v4()));
        let tok_path = dir.join("gateway.token");

        let (first, _) = load_or_create_persisted_token(&tok_path).unwrap();
        let rotated = rotate_persisted_token(&tok_path).unwrap();
        assert_ne!(first, rotated);
        assert!(rotated.starts_with("oxg_"));
        assert_eq!(rotated.len(), 68);

        let (loaded, created) = load_or_create_persisted_token(&tok_path).unwrap();
        assert!(!created);
        assert_eq!(loaded, rotated);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dotenv_loader_parses_values_without_overwriting_existing_env() {
        let dir = std::env::temp_dir().join(format!("oxidite_dotenv_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let env_path = dir.join(".env");
        let unique_key = format!("OXIDITE_TEST_DOTENV_{}", uuid::Uuid::new_v4().simple());
        let preset_key = format!("OXIDITE_TEST_PRESET_{}", uuid::Uuid::new_v4().simple());
        unsafe {
            std::env::set_var(&preset_key, "from_process");
        }
        std::fs::write(
            &env_path,
            format!("# comment\n{unique_key}=\"hello-world\"\nexport {preset_key}=from_file\n"),
        )
        .unwrap();

        let count = load_dotenv_file(&env_path);
        assert!(count >= 1);
        assert_eq!(std::env::var(&unique_key).unwrap(), "hello-world");
        assert_eq!(std::env::var(&preset_key).unwrap(), "from_process");

        unsafe {
            std::env::remove_var(&unique_key);
            std::env::remove_var(&preset_key);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
