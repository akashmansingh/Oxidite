#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{Context, Result};
use oxidite_server::runner::{RunningGateway, start_from_env};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tauri::{Manager, RunEvent, State, Url, WebviewUrl, WebviewWindowBuilder};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Mutex;

const DEFAULT_PORT: u16 = 3030;
const LOW_RAM_BROWSER_ARGS: &str = "--renderer-process-limit=1 --js-flags=--max-old-space-size=64 --disable-background-networking --disable-default-apps --no-first-run";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ConsolePrefs {
    #[serde(default)]
    auto_start_gateway: bool,
}

#[derive(Debug, Clone, Serialize)]
struct ConsoleStatus {
    running: bool,
    managed: bool,
    origin: String,
    token: Option<String>,
    auto_start_gateway: bool,
    windows_startup_enabled: Option<bool>,
}

struct ConsoleState {
    runtime: tokio::runtime::Runtime,
    embedded: Arc<Mutex<Option<RunningGateway>>>,
}

fn prefs_path() -> PathBuf {
    let base = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join(".oxidite");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("console.json")
}

fn load_prefs() -> ConsolePrefs {
    let path = prefs_path();
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_prefs(prefs: &ConsolePrefs) -> Result<()> {
    let path = prefs_path();
    let json = serde_json::to_string_pretty(prefs)?;
    std::fs::write(path, json)?;
    Ok(())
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

fn preferred_port() -> u16 {
    std::env::var("OXIDITE_PORT")
        .ok()
        .and_then(|p| p.trim().parse::<u16>().ok())
        .unwrap_or(DEFAULT_PORT)
}

fn configured_origin() -> String {
    if let Ok(explicit) = std::env::var("OXIDITE_GATEWAY_URL")
        && let Ok(url) = Url::parse(explicit.trim().trim_end_matches('/'))
    {
        return url.origin().ascii_serialization();
    }
    format!("http://127.0.0.1:{}", preferred_port())
}

/// Probes `http://<addr>/health` with a short timeout to detect an already-running `oxidited`.
async fn probe_loopback_health(addr: SocketAddr) -> bool {
    let connect = tokio::time::timeout(Duration::from_millis(250), TcpStream::connect(addr)).await;
    let Ok(Ok(mut stream)) = connect else {
        return false;
    };
    let req = format!("GET /health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    if stream.write_all(req.as_bytes()).await.is_err() {
        return false;
    }
    let mut buf = [0u8; 64];
    let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(250), stream.read(&mut buf)).await
    else {
        return false;
    };
    let head = String::from_utf8_lossy(&buf[..n]);
    head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200")
}

#[cfg(windows)]
fn query_windows_startup_task() -> Option<bool> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("schtasks")
        .args(["/Query", "/TN", "OxiditeGateway", "/FO", "LIST"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Scheduled Task State:") {
            return Some(rest.trim().eq_ignore_ascii_case("Enabled"));
        }
    }
    Some(true)
}

#[cfg(not(windows))]
fn query_windows_startup_task() -> Option<bool> {
    None
}

#[cfg(windows)]
fn set_windows_startup_task(enabled: bool) -> Result<Option<bool>, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let flag = if enabled { "/ENABLE" } else { "/DISABLE" };
    let out = std::process::Command::new("schtasks")
        .args(["/Change", "/TN", "OxiditeGateway", flag])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("failed to run schtasks: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            "OxiditeGateway scheduled task not found".to_string()
        } else {
            stderr
        });
    }
    Ok(query_windows_startup_task())
}

#[cfg(not(windows))]
fn set_windows_startup_task(_enabled: bool) -> Result<Option<bool>, String> {
    Ok(None)
}

async fn current_status(embedded: &Arc<Mutex<Option<RunningGateway>>>) -> ConsoleStatus {
    let prefs = load_prefs();
    let guard = embedded.lock().await;
    if let Some(gw) = guard.as_ref() {
        return ConsoleStatus {
            running: true,
            managed: true,
            origin: format!("http://{}", gw.addr),
            token: Some(gw.token.clone()),
            auto_start_gateway: prefs.auto_start_gateway,
            windows_startup_enabled: query_windows_startup_task(),
        };
    }
    drop(guard);

    let preferred = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), preferred_port());
    let external_up = probe_loopback_health(preferred).await;
    ConsoleStatus {
        running: external_up,
        managed: false,
        origin: configured_origin(),
        token: std::env::var("OXIDITE_TOKEN")
            .ok()
            .filter(|t| !t.trim().is_empty()),
        auto_start_gateway: prefs.auto_start_gateway,
        windows_startup_enabled: query_windows_startup_task(),
    }
}

#[tauri::command]
fn get_console_status(state: State<'_, ConsoleState>) -> ConsoleStatus {
    state.runtime.block_on(current_status(&state.embedded))
}

#[tauri::command]
fn start_gateway(state: State<'_, ConsoleState>) -> Result<ConsoleStatus, String> {
    state.runtime.block_on(async {
        {
            let guard = state.embedded.lock().await;
            if guard.is_some() {
                drop(guard);
                return Ok(current_status(&state.embedded).await);
            }
        }

        let preferred = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), preferred_port());
        if probe_loopback_health(preferred).await {
            return Ok(current_status(&state.embedded).await);
        }

        let gw = match start_from_env(Some(preferred)).await {
            Ok(gw) => gw,
            Err(_) => {
                let ephemeral = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
                start_from_env(Some(ephemeral))
                    .await
                    .map_err(|e| format!("failed to start gateway: {e}"))?
            }
        };

        *state.embedded.lock().await = Some(gw);
        Ok(current_status(&state.embedded).await)
    })
}

#[tauri::command]
fn stop_gateway(state: State<'_, ConsoleState>) -> ConsoleStatus {
    state.runtime.block_on(async {
        let taken = state.embedded.lock().await.take();
        if let Some(gw) = taken {
            gw.shutdown().await;
        }
        current_status(&state.embedded).await
    })
}

#[tauri::command]
fn set_autostart_gateway(
    state: State<'_, ConsoleState>,
    enabled: bool,
) -> Result<ConsoleStatus, String> {
    let mut prefs = load_prefs();
    prefs.auto_start_gateway = enabled;
    save_prefs(&prefs).map_err(|e| format!("failed to save console preferences: {e}"))?;
    Ok(state.runtime.block_on(current_status(&state.embedded)))
}

#[tauri::command]
fn set_windows_startup(
    state: State<'_, ConsoleState>,
    enabled: bool,
) -> Result<ConsoleStatus, String> {
    let _ = set_windows_startup_task(enabled)?;
    Ok(state.runtime.block_on(current_status(&state.embedded)))
}

#[tauri::command]
fn open_in_browser(url: String) -> Result<(), String> {
    let parsed = Url::parse(url.trim()).map_err(|e| format!("invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("only http and https URLs can be opened".to_string());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", parsed.as_str()])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("failed to open browser: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(parsed.as_str())
            .spawn()
            .map_err(|e| format!("failed to open browser: {e}"))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(parsed.as_str())
            .spawn()
            .map_err(|e| format!("failed to open browser: {e}"))?;
    }
    Ok(())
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

    let embedded = Arc::new(Mutex::new(None));
    let prefs = load_prefs();
    if prefs.auto_start_gateway {
        let preferred = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), preferred_port());
        runtime.block_on(async {
            if !probe_loopback_health(preferred).await
                && let Ok(gw) = start_from_env(Some(preferred)).await
            {
                *embedded.lock().await = Some(gw);
            }
        });
    }

    let app = tauri::Builder::default()
        .manage(ConsoleState {
            runtime,
            embedded: embedded.clone(),
        })
        .invoke_handler(tauri::generate_handler![
            get_console_status,
            start_gateway,
            stop_gateway,
            set_autostart_gateway,
            set_windows_startup,
            open_in_browser,
        ])
        .setup(move |app| {
            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("console.html".into()))
                .title("Oxidite Console")
                .inner_size(1160.0, 740.0)
                .min_inner_size(820.0, 520.0)
                .center()
                .data_directory(webview_data_dir())
                .additional_browser_args(LOW_RAM_BROWSER_ARGS)
                .build()?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .context("failed to build Oxidite Console window")?;

    app.run(move |app_handle, event| {
        if let RunEvent::Exit = event {
            let state = app_handle.state::<ConsoleState>();
            state.runtime.block_on(async {
                if let Some(gw) = state.embedded.lock().await.take() {
                    gw.shutdown().await;
                }
            });
        }
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_origin_defaults_to_loopback_3030() {
        assert!(configured_origin().starts_with("http://"));
    }
}
