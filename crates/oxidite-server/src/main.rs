use anyhow::Result;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

fn read_cli_master_token() -> Result<String> {
    if let Ok(explicit) = std::env::var("OXIDITE_TOKEN")
        && !explicit.trim().is_empty()
    {
        return Ok(explicit.trim().to_string());
    }
    let path = oxidite_server::runner::resolved_token_file_path();
    let (tok, _) = oxidite_server::runner::load_or_create_persisted_token(&path)?;
    Ok(tok)
}

fn send_pair_http_request(
    mut stream: TcpStream,
    addr: std::net::SocketAddr,
    host_header: &str,
    token: &str,
    tls_cert_path: Option<&str>,
) -> Result<String> {
    let body = r#"{"ttl_secs":600}"#;
    let req = format!(
        "POST /api/v1/devices/grant HTTP/1.1\r\nHost: {host_header}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut raw = String::new();
    if let Some(cert_path) = tls_cert_path {
        use rustls_pki_types::pem::PemObject;
        use rustls_pki_types::{CertificateDer, ServerName};
        use tokio_rustls::rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

        let mut roots = RootCertStore::empty();
        let certs = CertificateDer::pem_file_iter(cert_path)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        anyhow::ensure!(!certs.is_empty(), "No certificates found in {cert_path}");
        for cert in certs {
            roots.add(cert)?;
        }
        let cfg = std::sync::Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        );
        let server_name = ServerName::from(addr.ip());
        let conn = ClientConnection::new(cfg, server_name)?;
        let mut tls_stream = StreamOwned::new(conn, stream);
        tls_stream.write_all(req.as_bytes())?;
        tls_stream.flush()?;
        tls_stream.read_to_string(&mut raw)?;
    } else {
        stream.write_all(req.as_bytes())?;
        stream.read_to_string(&mut raw)?;
    }
    Ok(raw)
}

fn run_pair_subcommand() -> Result<()> {
    let token = read_cli_master_token()?;
    let host = std::env::var("OXIDITE_HOST")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "127.0.0.1".into());
    let trimmed_host = host.trim_matches(['[', ']']);
    let connect_host =
        if trimmed_host.eq_ignore_ascii_case("localhost") || trimmed_host == "0.0.0.0" {
            "127.0.0.1"
        } else if trimmed_host == "::" {
            "::1"
        } else {
            trimmed_host
        };
    let port: u16 = std::env::var("OXIDITE_PORT")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(3030);

    let tls_cert = std::env::var("OXIDITE_TLS_CERT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let socket_host = if connect_host.contains(':') {
        format!("[{connect_host}]")
    } else {
        connect_host.to_string()
    };
    let host_port = format!("{socket_host}:{port}");
    let scheme = if tls_cert.is_some() { "https" } else { "http" };
    let addr: std::net::SocketAddr = host_port.parse()?;
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).map_err(|e| {
        anyhow::anyhow!(
            "Could not connect to running oxidited at {scheme}://{addr} ({e}). Start `oxidited` or Oxidite Console first."
        )
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

    let raw = send_pair_http_request(stream, addr, &host_port, &token, tls_cert.as_deref())?;
    let (head, resp_body) = raw
        .split_once("\r\n\r\n")
        .ok_or_else(|| anyhow::anyhow!("Malformed HTTP response from oxidited"))?;
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    if status != 200 {
        anyhow::bail!("Gateway rejected pairing grant request (HTTP {status}): {resp_body}");
    }

    let parsed: serde_json::Value = serde_json::from_str(resp_body)?;
    let grant = parsed
        .get("grant")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Gateway response missing `grant` field"))?;
    let ttl = parsed
        .get("expires_in_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(600);

    let ts_url = oxidite_server::runner::detect_tailscale_remote_url();
    let pair_url = if let Some(ref base) = ts_url {
        format!("{base}/#pair={grant}")
    } else if let Some(share) = parsed.get("share_url").and_then(|v| v.as_str()) {
        share.to_string()
    } else {
        format!("{scheme}://{host_port}/#pair={grant}")
    };

    println!();
    println!(
        "Scan this QR code with your phone camera (valid for {} min, single-use):",
        (ttl / 60).max(1)
    );
    println!();
    match oxidite_server::qr::encode_qr(&pair_url) {
        Ok(matrix) => print!("{}", oxidite_server::qr::render_qr_unicode(&matrix)),
        Err(e) => eprintln!("(QR code unavailable: {e})"),
    }
    println!();
    println!("Pairing URL : {pair_url}");
    println!("Grant Token : {grant}");
    if ts_url.is_none() {
        println!();
        println!(
            "Note: Private Tailscale Serve is not active yet — this URL points to local loopback."
        );
        println!(
            "      Use 'Enable Phone Access' in Oxidite Console or run `tailscale serve --bg {port}` for phone access."
        );
    }
    Ok(())
}

fn handle_cli_subcommand() -> Result<bool> {
    let mut args = std::env::args().skip(1);
    let Some(cmd) = args.next() else {
        return Ok(false);
    };
    match cmd.as_str() {
        "pair" => {
            run_pair_subcommand()?;
            Ok(true)
        }
        "token" => {
            if let Ok(explicit) = std::env::var("OXIDITE_TOKEN")
                && !explicit.trim().is_empty()
            {
                println!("{}", explicit.trim());
                return Ok(true);
            }
            let path = oxidite_server::runner::resolved_token_file_path();
            let (tok, created) = oxidite_server::runner::load_or_create_persisted_token(&path)?;
            if created {
                eprintln!("Created new persistent gateway token at {}", path.display());
            }
            println!("{tok}");
            Ok(true)
        }
        "rotate-token" => {
            let path = oxidite_server::runner::resolved_token_file_path();
            let tok = oxidite_server::runner::rotate_persisted_token(&path)?;
            println!("Rotated persistent gateway token at {}:", path.display());
            println!("{tok}");
            println!(
                "Existing paired devices (od1. + Local Vault PIN) remain valid. Restart oxidited for the new master token to take effect."
            );
            Ok(true)
        }
        "-h" | "--help" | "help" => {
            println!("oxidited {}", env!("CARGO_PKG_VERSION"));
            println!();
            println!("Usage:");
            println!("  oxidited                Start the Oxidite session gateway");
            println!(
                "  oxidited pair           Generate a 10-minute single-use phone pairing QR code"
            );
            println!("  oxidited token          Print the persistent gateway bootstrap token");
            println!("  oxidited rotate-token   Rotate gateway.token (keeps paired devices valid)");
            Ok(true)
        }
        other => {
            anyhow::bail!("Unknown command '{other}'. Run `oxidited --help` for usage.");
        }
    }
}

fn main() -> Result<()> {
    // Load optional `.env` before spinning up Tokio worker threads (safe single-threaded env mutation).
    oxidite_server::runner::load_dotenv_from_default_locations();

    if handle_cli_subcommand()? {
        return Ok(());
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(run_server())
}

async fn run_server() -> Result<()> {
    let default_log_dir = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(|h| std::path::Path::new(&h).join(".oxidite").join("logs"))
        .unwrap_or_else(|_| std::path::PathBuf::from("logs"));
    let log_dir = std::env::var_os("OXIDITE_LOG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or(default_log_dir);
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
            eprintln!(
                "Warning: file logging disabled for {}: {err}",
                log_dir.display()
            );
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

    oxidite_server::runner::run_cli_from_env().await
}
