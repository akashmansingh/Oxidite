#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{Context, Result};
use oxidite_server::runner::{RunningGateway, start_from_env};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{RunEvent, Url, WebviewUrl, WebviewWindowBuilder};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const DEFAULT_PORT: u16 = 3030;
const CONSOLE_TOKEN_KEY: &str = "oxidite.console_token";
const LOW_RAM_BROWSER_ARGS: &str = "--renderer-process-limit=1 --js-flags=--max-old-space-size=64 --disable-background-networking --disable-default-apps --no-first-run";

struct GatewayTarget {
    origin: String,
    console_url: Url,
    init_token: Option<String>,
    embedded: Option<RunningGateway>,
}

/// Normalizes a gateway base URL and returns `(origin, console_url)`.
fn normalize_gateway_url(raw: &str) -> Result<(String, Url)> {
    let trimmed = raw.trim().trim_end_matches('/');
    let base = Url::parse(trimmed).with_context(|| format!("invalid gateway URL: {trimmed}"))?;
    let origin = base.origin().ascii_serialization();
    let console_url = Url::parse(&format!("{origin}/console"))?;
    Ok((origin, console_url))
}

/// Builds an origin-locked `initialization_script` so a loopback token is only placed in
/// `sessionStorage` on the exact gateway origin that belongs to this launch.
fn build_loopback_init_script(origin: &str, token: &str) -> String {
    let origin_js = serde_json::to_string(origin).unwrap_or_else(|_| "\"\"".to_string());
    let key_js = serde_json::to_string(CONSOLE_TOKEN_KEY).unwrap_or_else(|_| "\"\"".to_string());
    let tok_js = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        "(function(){{try{{if(window.location.origin==={origin_js}&&!window.sessionStorage.getItem({key_js})){{window.sessionStorage.setItem({key_js},{tok_js});}}}}catch(_){{}}}})();"
    )
}

fn webview_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_CACHE_HOME"))
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("Oxidite").join("ConsoleWebView");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Probes `http://<addr>/health` with a short timeout to detect an already-running `oxidited`.
async fn probe_loopback_health(addr: SocketAddr) -> bool {
    let connect = tokio::time::timeout(Duration::from_millis(300), TcpStream::connect(addr)).await;
    let Ok(Ok(mut stream)) = connect else {
        return false;
    };
    let req = format!("GET /health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    if stream.write_all(req.as_bytes()).await.is_err() {
        return false;
    }
    let mut buf = [0u8; 64];
    let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(300), stream.read(&mut buf)).await
    else {
        return false;
    };
    let head = String::from_utf8_lossy(&buf[..n]);
    head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200")
}

async fn resolve_gateway_target() -> Result<GatewayTarget> {
    if let Ok(explicit_url) = std::env::var("OXIDITE_GATEWAY_URL")
        && !explicit_url.trim().is_empty()
    {
        let (origin, console_url) = normalize_gateway_url(&explicit_url)?;
        let init_token = std::env::var("OXIDITE_TOKEN")
            .ok()
            .filter(|t| !t.trim().is_empty());
        return Ok(GatewayTarget {
            origin,
            console_url,
            init_token,
            embedded: None,
        });
    }

    let port = std::env::var("OXIDITE_PORT")
        .ok()
        .and_then(|p| p.trim().parse::<u16>().ok())
        .unwrap_or(DEFAULT_PORT);
    let preferred = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);

    if probe_loopback_health(preferred).await {
        let origin = format!("http://{preferred}");
        let console_url = Url::parse(&format!("{origin}/console"))?;
        let init_token = std::env::var("OXIDITE_TOKEN")
            .ok()
            .filter(|t| !t.trim().is_empty());
        tracing::info!(%origin, "Connected Oxidite Console to running gateway");
        return Ok(GatewayTarget {
            origin,
            console_url,
            init_token,
            embedded: None,
        });
    }

    let gw = match start_from_env(Some(preferred)).await {
        Ok(gw) => gw,
        Err(err) => {
            tracing::warn!(error = %err, "Preferred port busy; binding ephemeral loopback gateway");
            let ephemeral = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
            start_from_env(Some(ephemeral)).await?
        }
    };

    let origin = format!("http://{}", gw.addr);
    let console_url = Url::parse(&format!("{origin}/console"))?;
    let init_token = Some(gw.token.clone());
    tracing::info!(%origin, node_id = %gw.node_id, "Started embedded loopback gateway for Oxidite Console");
    Ok(GatewayTarget {
        origin,
        console_url,
        init_token,
        embedded: Some(gw),
    })
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,wry=warn,tao=warn".into()),
        )
        .init();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()
        .context("failed to start async runtime")?;

    let target = runtime.block_on(resolve_gateway_target())?;
    let origin = target.origin.clone();
    let console_url = target.console_url.clone();
    let init_token = target.init_token.clone();
    let embedded_slot = Arc::new(Mutex::new(target.embedded));
    let shutdown_slot = embedded_slot.clone();

    let app = tauri::Builder::default()
        .setup(move |app| {
            let mut builder =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::External(console_url))
                    .title("Oxidite Console")
                    .inner_size(1160.0, 740.0)
                    .min_inner_size(820.0, 520.0)
                    .center()
                    .data_directory(webview_data_dir())
                    .additional_browser_args(LOW_RAM_BROWSER_ARGS);

            if let Some(tok) = init_token {
                builder = builder.initialization_script(build_loopback_init_script(&origin, &tok));
            }

            builder.build()?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .context("failed to build Oxidite Console window")?;

    app.run(move |_app_handle, event| {
        if let RunEvent::Exit = event
            && let Some(gw) = shutdown_slot.lock().ok().and_then(|mut g| g.take())
        {
            runtime.block_on(gw.shutdown());
        }
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_gateway_origin_and_console_url() {
        let (origin, url) = normalize_gateway_url("http://127.0.0.1:3030/").unwrap();
        assert_eq!(origin, "http://127.0.0.1:3030");
        assert_eq!(url.as_str(), "http://127.0.0.1:3030/console");

        let (origin2, url2) = normalize_gateway_url("https://box.tailnet.ts.net/foo").unwrap();
        assert_eq!(origin2, "https://box.tailnet.ts.net");
        assert_eq!(url2.as_str(), "https://box.tailnet.ts.net/console");
    }

    #[test]
    fn init_script_guards_origin_and_escapes_token() {
        let script = build_loopback_init_script("http://127.0.0.1:3030", "tok\"with'quotes\\slash");
        assert!(script.contains("window.location.origin===\"http://127.0.0.1:3030\""));
        assert!(script.contains("oxidite.console_token"));
        assert!(script.contains("\\\"with'quotes\\\\slash"));
    }
}
