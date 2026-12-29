//! Native host management for Oxidite: local gateway lifecycle, OS startup task,
//! Tailscale Serve, prerequisites installer, and diagnostics.

use crate::gateway::{
    find_oxidited_binary, gateway_base_url, gateway_host_port, gateway_token_file_path,
    load_or_create_gateway_token, oxidite_data_dir,
};
use crate::tailscale_install::{InstallPlan, Os, plan_tailscale_install};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;

#[cfg_attr(not(windows), allow(dead_code))]
const SCHEDULED_TASK_NAME: &str = "OxiditeGateway";
const TAILSCALE_DNS_ADMIN_URL: &str = "https://login.tailscale.com/admin/dns";

const CMD_FAST_TIMEOUT: Duration = Duration::from_secs(12);
const CMD_TAILSCALE_ACTION_TIMEOUT: Duration = Duration::from_secs(45);
const CMD_INSTALL_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone)]
pub struct DiagnosticCheck {
    pub title: String,
    pub status: String, // "ok" | "warn" | "error"
    pub summary: String,
    pub detail: String,
    pub fix_id: Option<String>,
    pub fix_label: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DiagnosticsReport {
    pub gateway_running: bool,
    pub checks: Vec<DiagnosticCheck>,
}

#[derive(Debug, Clone)]
pub struct FixActionResult {
    pub ok: bool,
    pub message: String,
    pub output: String,
}

#[derive(Debug, Clone)]
pub struct StartupTaskState {
    pub task_name: String,
    pub exists: bool,
    pub enabled: bool,
    pub raw_state: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PrerequisiteStatus {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub version: Option<String>,
    pub install_method: Option<String>,
    pub install_command: String,
}

#[derive(Debug, Clone)]
pub struct PrerequisitesReport {
    pub items: Vec<PrerequisiteStatus>,
}

#[derive(Debug, Clone)]
pub struct PhoneAccessStatus {
    pub gateway_running: bool,
    pub tailscale_installed: bool,
    pub tailscale_logged_in: bool,
    pub tailscale_dns_name: Option<String>,
    pub tailscale_serve_url: Option<String>,
    pub funnel_active: bool,
    pub ready: bool,
    pub dns_admin_url: String,
}

#[derive(Debug, Clone)]
pub struct EnablePhoneAccessResult {
    pub ok: bool,
    pub message: String,
    pub output: String,
    pub status: PhoneAccessStatus,
}

/// Opens Windows voice typing, which writes into whatever has keyboard focus. There is no
/// public call for it, so this presses its shortcut, Win+H.
pub fn start_dictation() {
    if !cfg!(windows) {
        return;
    }
    const PRESS_WIN_H: &str = "Add-Type -Name K -Namespace Oxidite -MemberDefinition \
        '[DllImport(\"user32.dll\")] public static extern void keybd_event(byte k, byte s, uint f, System.UIntPtr e);'; \
        $z = [System.UIntPtr]::Zero; \
        [Oxidite.K]::keybd_event(0x5B, 0, 0, $z); [Oxidite.K]::keybd_event(0x48, 0, 0, $z); \
        [Oxidite.K]::keybd_event(0x48, 0, 2, $z); [Oxidite.K]::keybd_event(0x5B, 0, 2, $z)";
    let _ = hidden_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", PRESS_WIN_H])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

pub(crate) fn hidden_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null())
        .env_remove("OXIDITE_TOKEN")
        .env_remove("OXIDITE_DEVICE_TOKEN")
        .env_remove("OXIDITE_CLUSTER_TOKEN")
        .env_remove("OXIDITE_DATABASE_URL")
        .env_remove("OXIDITE_DIRECTORY_URL")
        .env_remove("POSTGRES_PASSWORD")
        .env_remove("TEST_SSHD_PASSWORD");
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

fn run_capture(program: &str, args: &[&str]) -> Result<(bool, String, String), String> {
    run_capture_timeout(program, args, CMD_FAST_TIMEOUT)
}

fn run_capture_timeout(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<(bool, String, String), String> {
    let mut child = hidden_command(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to launch '{program}': {e}"))?;

    let out_pipe = child.stdout.take();
    let err_pipe = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = out_pipe {
            let _ = p.take(512 * 1024).read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = err_pipe {
            let _ = p.take(512 * 1024).read_to_end(&mut buf);
        }
        buf
    });

    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    return Err(format!(
                        "Command '{program}' timed out after {}s",
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Failed waiting on '{program}': {e}"));
            }
        }
    };

    let stdout_bytes = out_thread.join().unwrap_or_default();
    let stderr_bytes = err_thread.join().unwrap_or_default();
    let stdout = String::from_utf8_lossy(&stdout_bytes).trim().to_string();
    let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
    Ok((status.success(), stdout, stderr))
}

fn connect_host() -> (String, u16, SocketAddr) {
    let (host, port) = gateway_host_port();
    let connect = match host.trim() {
        "0.0.0.0" | "localhost" => "127.0.0.1".to_string(),
        "::" => "::1".to_string(),
        other => other.trim_matches(['[', ']']).to_string(),
    };
    let addr_text = if connect.contains(':') {
        format!("[{connect}]:{port}")
    } else {
        format!("{connect}:{port}")
    };
    let addr = addr_text
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], port)));
    (connect, port, addr)
}

pub fn probe_gateway_http(path: &str) -> Result<u16, String> {
    let (host, port, addr) = connect_host();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(900))
        .map_err(|e| format!("TCP connect failed ({addr}): {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1200)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(900)));
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nUser-Agent: oxidite\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("Write failed: {e}"))?;
    let mut buf = [0u8; 512];
    let n = stream.read(&mut buf).unwrap_or(0);
    let head = String::from_utf8_lossy(&buf[..n]);
    head.lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("Malformed HTTP response from {path}"))
}

fn probe_gateway_ws_endpoint() -> Result<u16, String> {
    let (host, port, addr) = connect_host();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(900))
        .map_err(|e| format!("WS TCP connect failed: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(900)));
    let req = format!(
        "GET /ws HTTP/1.1\r\nHost: {host}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nOrigin: http://{host}:{port}\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("WS probe write failed: {e}"))?;
    let mut buf = [0u8; 256];
    let n = stream.read(&mut buf).unwrap_or(0);
    String::from_utf8_lossy(&buf[..n])
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| "Malformed WebSocket upgrade response".into())
}

fn wait_for_gateway_down(attempts: usize, delay_ms: u64) -> bool {
    for _ in 0..attempts {
        if probe_gateway_http("/health").is_err() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(delay_ms));
    }
    probe_gateway_http("/health").is_err()
}

pub fn start_gateway_blocking() -> FixActionResult {
    if probe_gateway_http("/health") == Ok(200) {
        return FixActionResult {
            ok: true,
            message: "Gateway is already running.".to_string(),
            output: gateway_base_url().to_string(),
        };
    }

    let Some(bin) = find_oxidited_binary() else {
        return FixActionResult {
            ok: false,
            message: "oxidited binary was not found.".to_string(),
            output: String::new(),
        };
    };

    if let Err(e) = load_or_create_gateway_token() {
        return FixActionResult {
            ok: false,
            message: format!("Failed to initialize persistent gateway token: {e}"),
            output: String::new(),
        };
    }

    let (host, port) = gateway_host_port();
    let data_dir = oxidite_data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    let db_path = data_dir.join("oxidite.db");
    let token_file = gateway_token_file_path();
    let known_hosts = data_dir.join("known_hosts");

    let mut cmd = Command::new(&bin);
    cmd.env("OXIDITE_HOST", &host)
        .env("OXIDITE_DATA_DIR", data_dir.as_os_str())
        .env("OXIDITE_PORT", port.to_string())
        .env("OXIDITE_DB_PATH", db_path.to_string_lossy().as_ref())
        .env("OXIDITE_TOKEN_FILE", token_file.to_string_lossy().as_ref())
        .env(
            "OXIDITE_KNOWN_HOSTS",
            known_hosts.to_string_lossy().as_ref(),
        )
        .env("OXIDITE_IDLE_SUSPEND_SECS", "21600")
        .env("OXIDITE_MAX_SESSIONS_PER_USER", "256")
        .env_remove("OXIDITE_TOKEN")
        .env_remove("OXIDITE_DEVICE_TOKEN")
        .env_remove("OXIDITE_CLUSTER_TOKEN")
        .env_remove("OXIDITE_DATABASE_URL")
        .env_remove("OXIDITE_DIRECTORY_URL")
        .env_remove("POSTGRES_PASSWORD")
        .env_remove("TEST_SSHD_PASSWORD")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(remote_url) = detect_tailscale_serve_url() {
        cmd.env("OXIDITE_ALLOWED_ORIGINS", remote_url);
    }
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);

    match cmd.spawn() {
        Ok(mut child) => {
            for _ in 0..25 {
                if probe_gateway_http("/health") == Ok(200) {
                    return FixActionResult {
                        ok: true,
                        message: format!("Started oxidited at http://{host}:{port}."),
                        output: bin.display().to_string(),
                    };
                }
                if let Ok(Some(status)) = child.try_wait() {
                    return FixActionResult {
                        ok: false,
                        message: format!("oxidited exited early ({status})."),
                        output: format!("Binary: {}", bin.display()),
                    };
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            FixActionResult {
                ok: false,
                message: "Launched oxidited, but /health did not respond within 5s.".to_string(),
                output: format!("Binary: {}", bin.display()),
            }
        }
        Err(e) => FixActionResult {
            ok: false,
            message: format!("Failed to spawn {}: {e}", bin.display()),
            output: String::new(),
        },
    }
}

pub fn stop_gateway_blocking(
    rt: &tokio::runtime::Handle,
    base_url: &str,
    token: &str,
) -> FixActionResult {
    if !token.is_empty()
        && let Ok(rest) = oxidite_client::RestClient::new(
            base_url,
            oxidite_client::TlsPolicy::Plain,
            Some(token.to_string()),
        )
        && rt.block_on(rest.admin_shutdown()).is_ok()
        && wait_for_gateway_down(15, 200)
    {
        return FixActionResult {
            ok: true,
            message: "Gracefully stopped oxidited gateway.".to_string(),
            output: String::new(),
        };
    }

    #[cfg(windows)]
    {
        if let Ok((true, _, _)) = run_capture("taskkill.exe", &["/IM", "oxidited.exe"])
            && wait_for_gateway_down(8, 200)
        {
            return FixActionResult {
                ok: true,
                message: "Stopped oxidited gateway process cleanly.".to_string(),
                output: String::new(),
            };
        }
        match run_capture("taskkill.exe", &["/IM", "oxidited.exe", "/F"]) {
            Ok((ok, out, err)) => {
                let not_running = err.to_ascii_lowercase().contains("not found");
                FixActionResult {
                    ok: ok || not_running,
                    message: if ok {
                        "Stopped oxidited gateway process.".to_string()
                    } else if not_running {
                        "oxidited is not currently running.".to_string()
                    } else {
                        "Failed to stop oxidited.".to_string()
                    },
                    output: if err.is_empty() { out } else { err },
                }
            }
            Err(e) => FixActionResult {
                ok: false,
                message: e,
                output: String::new(),
            },
        }
    }

    #[cfg(not(windows))]
    {
        match run_capture("pkill", &["-TERM", "-x", "oxidited"]) {
            Ok((true, _, _)) => {
                if wait_for_gateway_down(15, 200) {
                    return FixActionResult {
                        ok: true,
                        message: "Stopped oxidited gateway process.".to_string(),
                        output: String::new(),
                    };
                }
                let _ = run_capture("pkill", &["-KILL", "-x", "oxidited"]);
                let down = wait_for_gateway_down(5, 200);
                FixActionResult {
                    ok: down,
                    message: if down {
                        "Stopped oxidited gateway process.".to_string()
                    } else {
                        "Timed out stopping oxidited gateway process.".to_string()
                    },
                    output: String::new(),
                }
            }
            Ok((false, out, err)) => {
                let down = wait_for_gateway_down(1, 50);
                FixActionResult {
                    ok: down,
                    message: if down {
                        "oxidited is not currently running.".to_string()
                    } else {
                        "No running oxidited process stopped.".to_string()
                    },
                    output: if err.is_empty() { out } else { err },
                }
            }
            Err(e) => FixActionResult {
                ok: false,
                message: e,
                output: String::new(),
            },
        }
    }
}

fn find_program(name: &str) -> Option<String> {
    #[cfg(windows)]
    {
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                for ext in ["exe", "cmd", "bat"] {
                    let cand = if name.contains('.') {
                        dir.join(name)
                    } else {
                        dir.join(format!("{name}.{ext}"))
                    };
                    if cand.is_file() {
                        return Some(cand.to_string_lossy().into_owned());
                    }
                }
            }
        }
        if name.eq_ignore_ascii_case("tailscale") {
            for env_var in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
                if let Some(root) = std::env::var_os(env_var) {
                    let cand = PathBuf::from(root).join("Tailscale").join("tailscale.exe");
                    if cand.is_file() {
                        return Some(cand.to_string_lossy().into_owned());
                    }
                }
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        const EXTRA_DIRS: &[&str] = &[
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/usr/sbin",
            "/sbin",
            "/snap/bin",
        ];
        let path_dirs = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
            .unwrap_or_default();
        path_dirs
            .into_iter()
            .chain(EXTRA_DIRS.iter().map(PathBuf::from))
            .map(|dir| dir.join(name))
            .find(|p| {
                p.metadata()
                    .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false)
            })
            .map(|p| p.to_string_lossy().into_owned())
    }
}

fn tailscale_program() -> String {
    if let Some(found) = find_program("tailscale") {
        return found;
    }
    #[cfg(target_os = "macos")]
    {
        let bundled = "/Applications/Tailscale.app/Contents/MacOS/Tailscale";
        if std::path::Path::new(bundled).is_file() {
            return bundled.to_string();
        }
    }
    "tailscale".to_string()
}

pub fn detect_tailscale_serve_url() -> Option<String> {
    let (st_ok, st_out, _) = run_capture(&tailscale_program(), &["status", "--json"]).ok()?;
    if !st_ok || st_out.is_empty() {
        return None;
    }
    let st_val: serde_json::Value = serde_json::from_str(&st_out).ok()?;
    if st_val.get("BackendState").and_then(|v| v.as_str()) != Some("Running") {
        return None;
    }
    let (ok, stdout, _) = run_capture(&tailscale_program(), &["serve", "status", "--json"]).ok()?;
    if !ok || stdout.is_empty() {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(&stdout).ok()?;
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

fn detect_tailscale_funnel_active() -> bool {
    let Ok((ok, stdout, _)) = run_capture(&tailscale_program(), &["funnel", "status", "--json"])
    else {
        return false;
    };
    if !ok || stdout.trim().is_empty() {
        return false;
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&stdout) else {
        return false;
    };
    val.get("AllowFunnel")
        .and_then(|v| v.as_object())
        .is_some_and(|m| m.values().any(|v| v.as_bool() == Some(true)))
}

pub fn inspect_phone_access_status() -> PhoneAccessStatus {
    let gateway_running = probe_gateway_http("/health") == Ok(200);
    let tailscale_installed = run_capture(&tailscale_program(), &["version"])
        .map(|(ok, _, _)| ok)
        .unwrap_or(false);
    let mut tailscale_logged_in = false;
    let mut tailscale_dns_name = None;

    if tailscale_installed
        && let Ok((true, out, _)) = run_capture(&tailscale_program(), &["status", "--json"])
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&out)
    {
        tailscale_logged_in = val.get("BackendState").and_then(|v| v.as_str()) == Some("Running");
        tailscale_dns_name = val
            .pointer("/Self/DNSName")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().trim_end_matches('.').to_string())
            .filter(|s| !s.is_empty());
    }

    let tailscale_serve_url = if tailscale_logged_in {
        detect_tailscale_serve_url()
    } else {
        None
    };
    let funnel_active = if tailscale_logged_in {
        detect_tailscale_funnel_active()
    } else {
        false
    };
    let ready = gateway_running
        && tailscale_installed
        && tailscale_logged_in
        && tailscale_serve_url.is_some()
        && !funnel_active;

    PhoneAccessStatus {
        gateway_running,
        tailscale_installed,
        tailscale_logged_in,
        tailscale_dns_name,
        tailscale_serve_url,
        funnel_active,
        ready,
        dns_admin_url: TAILSCALE_DNS_ADMIN_URL.into(),
    }
}

fn combine_out_err(out: &str, err: &str) -> String {
    match (out.is_empty(), err.is_empty()) {
        (true, true) => String::new(),
        (false, true) => out.to_string(),
        (true, false) => err.to_string(),
        (false, false) => format!("{out}\n{err}"),
    }
}

fn clean_cmd_error(stderr: &str) -> String {
    stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("System command failed.")
        .chars()
        .take(220)
        .collect()
}

fn extract_tailscale_login_url(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|w| w.starts_with("https://login.tailscale.com/"))
        .map(|u| {
            u.trim_end_matches(['.', ',', ';', ')', '"', '\''])
                .to_string()
        })
}

fn ensure_tailscale_connected_blocking() -> (bool, String, String, PhoneAccessStatus) {
    let mut logs = Vec::new();
    let initial = inspect_phone_access_status();
    if !initial.tailscale_installed {
        return (
            false,
            "Tailscale is not installed yet.".into(),
            String::new(),
            initial,
        );
    }
    if initial.tailscale_logged_in {
        return (true, "Tailscale connected.".into(), String::new(), initial);
    }

    match run_capture_timeout(
        &tailscale_program(),
        &["up", "--timeout=8s"],
        CMD_TAILSCALE_ACTION_TIMEOUT,
    ) {
        Ok((_ok, out, err)) => {
            let combined = combine_out_err(&out, &err);
            if !combined.trim().is_empty() {
                logs.push(combined.clone());
            }
            if let Some(url) = extract_tailscale_login_url(&combined) {
                let _ = open_url_in_default_browser(&url);
                logs.push(format!("Opened Tailscale sign-in URL in browser: {url}"));
            }
        }
        Err(e) => logs.push(format!("tailscale up failed: {e}")),
    }

    for _ in 0..4 {
        if inspect_phone_access_status().tailscale_logged_in {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let st = inspect_phone_access_status();
    let ok = st.tailscale_logged_in;
    let msg = if ok {
        "Tailscale connected.".into()
    } else {
        "Complete Tailscale sign-in in the browser or Tailscale tray icon, then retry.".into()
    };
    (ok, msg, logs.join("\n"), st)
}

pub fn enable_phone_access_blocking(
    rt: &tokio::runtime::Handle,
    base_url: &str,
    token: &str,
) -> EnablePhoneAccessResult {
    let mut logs = Vec::new();
    let initial = inspect_phone_access_status();
    if !initial.tailscale_installed {
        return EnablePhoneAccessResult {
            ok: false,
            message: "Tailscale is not installed yet. Install Tailscale from Settings first."
                .into(),
            output: String::new(),
            status: initial,
        };
    }

    if !initial.tailscale_logged_in {
        let (ok, msg, out, st) = ensure_tailscale_connected_blocking();
        if !out.is_empty() {
            logs.push(out);
        }
        if !ok {
            return EnablePhoneAccessResult {
                ok: false,
                message: msg,
                output: logs.join("\n"),
                status: st,
            };
        }
    }

    let (_, port) = gateway_host_port();
    let port_str = port.to_string();
    let serve_was_missing = initial.tailscale_serve_url.is_none();

    match run_capture_timeout(
        &tailscale_program(),
        &["serve", "--bg", &port_str],
        CMD_TAILSCALE_ACTION_TIMEOUT,
    ) {
        Ok((ok, out, err)) => {
            let combined = combine_out_err(&out, &err);
            if !combined.is_empty() {
                logs.push(combined.clone());
            }
            let lc = combined.to_ascii_lowercase();
            let needs_certs = !ok
                && (lc.contains("https")
                    || lc.contains("cert")
                    || lc.contains("magicdns")
                    || lc.contains("enable"));
            if !ok {
                let st = inspect_phone_access_status();
                return EnablePhoneAccessResult {
                    ok: false,
                    message: if needs_certs {
                        "Enable MagicDNS and HTTPS Certificates once in your Tailscale DNS Console, then retry."
                            .into()
                    } else {
                        format!(
                            "Failed to enable Tailscale Serve HTTPS: {}",
                            clean_cmd_error(&combined)
                        )
                    },
                    output: logs.join("\n"),
                    status: st,
                };
            }
        }
        Err(e) => {
            let st = inspect_phone_access_status();
            return EnablePhoneAccessResult {
                ok: false,
                message: format!("Failed to run tailscale serve: {e}"),
                output: logs.join("\n"),
                status: st,
            };
        }
    }

    if detect_tailscale_funnel_active() {
        let _ = run_capture(&tailscale_program(), &["funnel", "reset"]);
        let _ = run_capture_timeout(
            &tailscale_program(),
            &["serve", "--bg", &port_str],
            CMD_TAILSCALE_ACTION_TIMEOUT,
        );
        logs.push(
            "Reset unexpected Tailscale Funnel so access remains private-tailnet only.".into(),
        );
    }

    let remote_url = detect_tailscale_serve_url();
    if !initial.gateway_running {
        logs.push(start_gateway_blocking().message);
    } else if serve_was_missing && remote_url.is_some() {
        let stop_res = stop_gateway_blocking(rt, base_url, token);
        logs.push(stop_res.message.clone());
        if stop_res.ok {
            logs.push(start_gateway_blocking().message);
        }
    }

    #[cfg(windows)]
    if query_startup_task_blocking().exists {
        let _ = register_startup_task_blocking();
    }

    let final_st = inspect_phone_access_status();
    let ok = final_st.ready;
    let message = if ok {
        format!(
            "Tailscale Serve live at {}.",
            final_st
                .tailscale_serve_url
                .as_deref()
                .unwrap_or("your Tailscale URL")
        )
    } else {
        "Tailscale Serve enabled; waiting for gateway and Tailscale HTTPS URL.".into()
    };

    EnablePhoneAccessResult {
        ok,
        message,
        output: logs.join("\n"),
        status: final_st,
    }
}

fn current_user_is_root() -> bool {
    #[cfg(unix)]
    {
        run_capture("id", &["-u"])
            .map(|(ok, out, _)| ok && out.trim() == "0")
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn tailscale_install_plan() -> Result<InstallPlan, String> {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok();
    plan_tailscale_install(
        Os::current(),
        &find_program,
        current_user_is_root(),
        user.as_deref(),
    )
}

fn run_install_plan(plan: &InstallPlan, display_name: &str) -> FixActionResult {
    let mut transcript = Vec::new();
    for step in &plan.steps {
        let (program, args) = step.argv.split_first().expect("install step has a program");
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        match run_capture_timeout(program, &arg_refs, CMD_INSTALL_TIMEOUT) {
            Ok((ok, out, err)) => {
                let text = combine_out_err(&out, &err);
                if !text.is_empty() {
                    transcript.push(text);
                }
                if !ok && !step.optional {
                    return FixActionResult {
                        ok: false,
                        message: format!("Installing {display_name} via {} failed.", plan.method),
                        output: format!(
                            "{}\n\nRun manually: {}",
                            transcript.join("\n"),
                            plan.display_command
                        ),
                    };
                }
            }
            Err(e) if step.optional => transcript.push(e),
            Err(e) => {
                return FixActionResult {
                    ok: false,
                    message: e,
                    output: format!("Run manually: {}", plan.display_command),
                };
            }
        }
    }
    FixActionResult {
        ok: true,
        message: format!("Installed {display_name} via {}.", plan.method),
        output: transcript.join("\n"),
    }
}

pub fn check_prerequisites_blocking() -> PrerequisitesReport {
    let ts_version = run_capture(&tailscale_program(), &["version"])
        .ok()
        .filter(|(ok, _, _)| *ok)
        .map(|(_, out, _)| out.lines().next().unwrap_or("installed").trim().to_string());
    let plan = tailscale_install_plan();
    let (install_method, install_command) = match &plan {
        Ok(p) => (Some(p.method.to_string()), p.display_command.clone()),
        Err(why) => (None, why.clone()),
    };
    PrerequisitesReport {
        items: vec![PrerequisiteStatus {
            id: "tailscale".into(),
            name: "Tailscale VPN & Serve (tailnet HTTPS)".into(),
            installed: ts_version.is_some(),
            version: ts_version,
            install_method,
            install_command,
        }],
    }
}

pub fn install_prerequisites_blocking(targets: &[String]) -> FixActionResult {
    let mut outputs = Vec::new();
    let mut all_ok = true;
    for t in targets {
        if t != "tailscale" {
            continue;
        }
        let res = match tailscale_install_plan() {
            Ok(plan) => run_install_plan(&plan, "Tailscale"),
            Err(message) => FixActionResult {
                ok: false,
                message,
                output: String::new(),
            },
        };
        if !res.ok {
            all_ok = false;
        }
        outputs.push(format!("{}: {}\n{}", t, res.message, res.output));
    }
    FixActionResult {
        ok: all_ok,
        message: if all_ok {
            "Prerequisite installation completed.".into()
        } else {
            "Prerequisite installation failed.".into()
        },
        output: outputs.join("\n\n"),
    }
}

pub fn run_diagnostics_blocking() -> DiagnosticsReport {
    let gw_url = gateway_base_url().to_string();
    let mut checks = Vec::new();

    let health = probe_gateway_http("/health");
    let ready = probe_gateway_http("/ready");
    let ws = probe_gateway_ws_endpoint();
    let gw_running = health == Ok(200);

    if gw_running {
        let ready_ok = ready == Ok(200);
        let ws_ok = matches!(ws.as_ref().copied().unwrap_or(0), 101 | 400 | 401 | 426);
        checks.push(DiagnosticCheck {
            title: "Oxidite Gateway".into(),
            status: if ready_ok && ws_ok { "ok" } else { "warn" }.into(),
            summary: if ready_ok {
                "Gateway running and ready".into()
            } else {
                "Gateway /health is up, but /ready is not ready".into()
            },
            detail: format!(
                "URL: {gw_url} · /health=200 · /ready={} · /ws={}",
                ready.map(|c| c.to_string()).unwrap_or_else(|e| e),
                ws.map(|c| c.to_string()).unwrap_or_else(|e| e),
            ),
            fix_id: None,
            fix_label: None,
        });
    } else {
        checks.push(DiagnosticCheck {
            title: "Oxidite Gateway".into(),
            status: "error".into(),
            summary: "Gateway is not reachable".into(),
            detail: format!("URL: {gw_url} · {}", health.err().unwrap_or_default()),
            fix_id: Some("start_gateway".into()),
            fix_label: Some("Start Gateway".into()),
        });
    }

    let phone = inspect_phone_access_status();
    if phone.tailscale_installed {
        if phone.tailscale_logged_in {
            checks.push(DiagnosticCheck {
                title: "Tailscale VPN".into(),
                status: "ok".into(),
                summary: "Connected".into(),
                detail: phone
                    .tailscale_dns_name
                    .clone()
                    .unwrap_or_else(|| "Tailnet online".into()),
                fix_id: None,
                fix_label: None,
            });
        } else {
            checks.push(DiagnosticCheck {
                title: "Tailscale VPN".into(),
                status: "warn".into(),
                summary: "Installed, needs sign-in".into(),
                detail: "Connect Tailscale for remote HTTPS access.".into(),
                fix_id: Some("connect_tailscale".into()),
                fix_label: Some("Connect Tailscale".into()),
            });
        }
    } else {
        let plan = tailscale_install_plan();
        checks.push(DiagnosticCheck {
            title: "Tailscale VPN".into(),
            status: "warn".into(),
            summary: "Tailscale not installed".into(),
            detail: match &plan {
                Ok(p) => format!("Runs: {}", p.display_command),
                Err(why) => why.clone(),
            },
            fix_id: plan.as_ref().ok().map(|_| "install_tailscale".into()),
            fix_label: plan
                .as_ref()
                .ok()
                .map(|p| format!("Install via {}", p.method)),
        });
    }

    if let Some(ref url) = phone.tailscale_serve_url {
        checks.push(DiagnosticCheck {
            title: "Tailscale Serve (HTTPS)".into(),
            status: "ok".into(),
            summary: "Remote HTTPS proxy active".into(),
            detail: format!("Remote URL: {url}"),
            fix_id: None,
            fix_label: None,
        });
    } else if phone.tailscale_logged_in {
        let (_, port) = gateway_host_port();
        checks.push(DiagnosticCheck {
            title: "Tailscale Serve (HTTPS)".into(),
            status: "warn".into(),
            summary: format!("Not forwarding port {port}"),
            detail: format!("Enable `tailscale serve --bg {port}` for tailnet HTTPS access."),
            fix_id: Some("enable_tailscale_serve".into()),
            fix_label: Some("Enable Tailscale Serve".into()),
        });
    }

    DiagnosticsReport {
        gateway_running: gw_running,
        checks,
    }
}

pub fn fix_diagnostic_issue_blocking(
    issue_id: &str,
    rt: &tokio::runtime::Handle,
    base_url: &str,
    token: &str,
) -> FixActionResult {
    match issue_id {
        "start_gateway" => start_gateway_blocking(),
        "install_tailscale" => match tailscale_install_plan() {
            Ok(plan) => run_install_plan(&plan, "Tailscale"),
            Err(message) => FixActionResult {
                ok: false,
                message,
                output: String::new(),
            },
        },
        "connect_tailscale" => {
            let (ok, message, output, _) = ensure_tailscale_connected_blocking();
            FixActionResult {
                ok,
                message,
                output,
            }
        }
        "enable_tailscale_serve" => {
            let r = enable_phone_access_blocking(rt, base_url, token);
            FixActionResult {
                ok: r.ok,
                message: r.message,
                output: r.output,
            }
        }
        other => FixActionResult {
            ok: false,
            message: format!("Unknown diagnostic fix '{other}'"),
            output: String::new(),
        },
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_schtasks_status(stdout: &str) -> String {
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("Status:")
            .or_else(|| trimmed.strip_prefix("Scheduled Task State:"))
        {
            let val = rest.trim();
            if !val.is_empty() {
                return val.to_string();
            }
        }
    }
    "Ready".to_string()
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub fn query_startup_task_blocking() -> StartupTaskState {
    #[cfg(target_os = "linux")]
    {
        const UNIT_NAME: &str = "oxidited.service";
        let unit_exists = std::env::var_os("HOME")
            .map(PathBuf::from)
            .is_some_and(|h| h.join(".config/systemd/user").join(UNIT_NAME).is_file())
            || std::path::Path::new("/usr/lib/systemd/user")
                .join(UNIT_NAME)
                .is_file();
        match run_capture("systemctl", &["--user", "is-enabled", UNIT_NAME]) {
            Ok((true, stdout, _)) => {
                let st = stdout.trim().to_string();
                StartupTaskState {
                    task_name: UNIT_NAME.into(),
                    exists: true,
                    enabled: st == "enabled" || st == "static",
                    raw_state: if st.is_empty() { "enabled".into() } else { st },
                    error: None,
                }
            }
            Ok((false, stdout, stderr)) => {
                let out_s = stdout.trim().to_string();
                let exists = unit_exists || out_s == "disabled" || out_s == "masked";
                StartupTaskState {
                    task_name: UNIT_NAME.into(),
                    exists,
                    enabled: false,
                    raw_state: if exists {
                        if out_s.is_empty() {
                            "disabled".into()
                        } else {
                            out_s.clone()
                        }
                    } else {
                        "Not registered".into()
                    },
                    error: if exists
                        || out_s == "not-found"
                        || stderr.to_ascii_lowercase().contains("not-found")
                        || stderr.to_ascii_lowercase().contains("no such file")
                    {
                        None
                    } else {
                        Some(clean_cmd_error(&stderr))
                    },
                }
            }
            Err(e) => StartupTaskState {
                task_name: UNIT_NAME.into(),
                exists: unit_exists,
                enabled: false,
                raw_state: "Unavailable".into(),
                error: Some(e),
            },
        }
    }

    #[cfg(target_os = "macos")]
    {
        const LABEL: &str = "dev.akashmansingh.oxidited";
        let plist = std::env::var_os("HOME").map(PathBuf::from).map(|h| {
            h.join("Library/LaunchAgents")
                .join(format!("{LABEL}.plist"))
        });
        if !plist.as_ref().is_some_and(|p| p.is_file()) {
            return StartupTaskState {
                task_name: LABEL.into(),
                exists: false,
                enabled: false,
                raw_state: "Not registered".into(),
                error: None,
            };
        }
        let loaded = run_capture("launchctl", &["list", LABEL])
            .map(|(ok, _, _)| ok)
            .unwrap_or(false);
        StartupTaskState {
            task_name: LABEL.into(),
            exists: true,
            enabled: loaded,
            raw_state: if loaded { "Loaded" } else { "Disabled" }.into(),
            error: None,
        }
    }

    #[cfg(windows)]
    {
        match run_capture(
            "schtasks.exe",
            &["/Query", "/TN", SCHEDULED_TASK_NAME, "/FO", "LIST"],
        ) {
            Ok((true, stdout, _)) => {
                let raw_state = parse_schtasks_status(&stdout);
                let enabled = !raw_state.eq_ignore_ascii_case("Disabled") && !raw_state.is_empty();
                StartupTaskState {
                    task_name: SCHEDULED_TASK_NAME.into(),
                    exists: true,
                    enabled,
                    raw_state,
                    error: None,
                }
            }
            Ok((false, _, stderr)) => {
                let low = stderr.to_ascii_lowercase();
                let missing = low.contains("cannot find") || low.contains("does not exist");
                StartupTaskState {
                    task_name: SCHEDULED_TASK_NAME.into(),
                    exists: false,
                    enabled: false,
                    raw_state: if missing { "Not registered" } else { "Error" }.into(),
                    error: if missing {
                        None
                    } else {
                        Some(clean_cmd_error(&stderr))
                    },
                }
            }
            Err(e) => StartupTaskState {
                task_name: SCHEDULED_TASK_NAME.into(),
                exists: false,
                enabled: false,
                raw_state: "Error".into(),
                error: Some(e),
            },
        }
    }
}

pub fn set_startup_task_enabled_blocking(enabled: bool) -> StartupTaskState {
    #[cfg(target_os = "linux")]
    {
        const UNIT_NAME: &str = "oxidited.service";
        let args: &[&str] = if enabled {
            &["--user", "enable", "--now", UNIT_NAME]
        } else {
            &["--user", "disable", "--now", UNIT_NAME]
        };
        let res = run_capture("systemctl", args);
        let mut refreshed = query_startup_task_blocking();
        if let Ok((false, _, stderr)) = res {
            refreshed.error = Some(clean_cmd_error(&stderr));
        } else if let Err(e) = res {
            refreshed.error = Some(e);
        }
        refreshed
    }

    #[cfg(target_os = "macos")]
    {
        const LABEL: &str = "dev.akashmansingh.oxidited";
        let Some(plist) = std::env::var_os("HOME").map(PathBuf::from).map(|h| {
            h.join("Library/LaunchAgents")
                .join(format!("{LABEL}.plist"))
        }) else {
            return query_startup_task_blocking();
        };
        let plist_str = plist.to_string_lossy().into_owned();
        let res = if enabled {
            run_capture("launchctl", &["load", "-w", &plist_str])
        } else {
            run_capture("launchctl", &["unload", "-w", &plist_str])
        };
        let mut refreshed = query_startup_task_blocking();
        if let Ok((false, _, stderr)) = res {
            refreshed.error = Some(clean_cmd_error(&stderr));
        } else if let Err(e) = res {
            refreshed.error = Some(e);
        }
        refreshed
    }

    #[cfg(windows)]
    {
        let flag = if enabled { "/ENABLE" } else { "/DISABLE" };
        let mut toggle_res = run_capture(
            "schtasks.exe",
            &["/Change", "/TN", SCHEDULED_TASK_NAME, flag],
        );
        if let Ok((false, _, ref stderr)) = toggle_res
            && stderr.to_ascii_lowercase().contains("access is denied")
        {
            let ps_arg = format!(
                "$p = Start-Process schtasks.exe -ArgumentList '/Change','/TN','{SCHEDULED_TASK_NAME}','{flag}' -Verb RunAs -Wait -PassThru -WindowStyle Hidden; exit $p.ExitCode"
            );
            toggle_res = run_capture("powershell.exe", &["-NoProfile", "-Command", &ps_arg]);
        }
        let mut refreshed = query_startup_task_blocking();
        if let Ok((false, _, stderr)) = toggle_res {
            refreshed.error = Some(clean_cmd_error(&stderr));
        } else if let Err(e) = toggle_res {
            refreshed.error = Some(e);
        }
        refreshed
    }
}

pub fn register_startup_task_blocking() -> StartupTaskState {
    #[cfg(target_os = "linux")]
    {
        const UNIT_NAME: &str = "oxidited.service";
        let Some(bin) = find_oxidited_binary() else {
            let mut st = query_startup_task_blocking();
            st.error = Some("Cannot register systemd unit: oxidited binary not found.".into());
            return st;
        };
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return query_startup_task_blocking();
        };
        let unit_dir = home.join(".config/systemd/user");
        let _ = std::fs::create_dir_all(&unit_dir);
        let (host, port) = gateway_host_port();
        let exec = bin.display().to_string().replace('%', "%%");
        let unit = format!(
            "[Unit]\nDescription=Oxidite Persistent Gateway\nAfter=network-online.target\n\n[Service]\nType=simple\nEnvironment=OXIDITE_HOST={host}\nEnvironment=OXIDITE_PORT={port}\nEnvironment=OXIDITE_IDLE_SUSPEND_SECS=21600\nExecStart=\"{exec}\"\nRestart=on-failure\nRestartSec=3\n\n[Install]\nWantedBy=default.target\n"
        );
        if let Err(e) = std::fs::write(unit_dir.join(UNIT_NAME), unit) {
            let mut st = query_startup_task_blocking();
            st.error = Some(format!("Failed to write systemd unit: {e}"));
            return st;
        }
        let _ = run_capture("systemctl", &["--user", "daemon-reload"]);
        set_startup_task_enabled_blocking(true)
    }

    #[cfg(target_os = "macos")]
    {
        const LABEL: &str = "dev.akashmansingh.oxidited";
        let Some(bin) = find_oxidited_binary() else {
            let mut st = query_startup_task_blocking();
            st.error = Some("Cannot register LaunchAgent: oxidited binary not found.".into());
            return st;
        };
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return query_startup_task_blocking();
        };
        let agents_dir = home.join("Library/LaunchAgents");
        let _ = std::fs::create_dir_all(&agents_dir);
        let (host, port) = gateway_host_port();
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key><string>{LABEL}</string>\n  <key>ProgramArguments</key><array><string>{}</string></array>\n  <key>EnvironmentVariables</key><dict>\n    <key>OXIDITE_HOST</key><string>{}</string>\n    <key>OXIDITE_PORT</key><string>{port}</string>\n    <key>OXIDITE_IDLE_SUSPEND_SECS</key><string>21600</string>\n  </dict>\n  <key>RunAtLoad</key><true/>\n  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>\n</dict>\n</plist>\n",
            xml_escape(&bin.to_string_lossy()),
            xml_escape(&host),
        );
        if let Err(e) = std::fs::write(agents_dir.join(format!("{LABEL}.plist")), plist) {
            let mut st = query_startup_task_blocking();
            st.error = Some(format!("Failed to write LaunchAgent plist: {e}"));
            return st;
        }
        set_startup_task_enabled_blocking(true)
    }

    #[cfg(windows)]
    {
        let Some(bin) = find_oxidited_binary() else {
            let mut st = query_startup_task_blocking();
            st.error = Some("Cannot register task: oxidited.exe not found.".into());
            return st;
        };
        let (host, port) = gateway_host_port();
        let data_dir = oxidite_data_dir();
        let log_dir = data_dir.join("logs");
        let db_path = data_dir.join("oxidite.db");
        if let Err(e) = std::fs::create_dir_all(&log_dir) {
            let mut st = query_startup_task_blocking();
            st.error = Some(format!("Failed to prepare .oxidite directory: {e}"));
            return st;
        }
        let launcher_path = data_dir.join("start-oxidited.cmd");
        let token_file = gateway_token_file_path();
        let known_hosts_file = data_dir.join("known_hosts");
        let allowed_origins = detect_tailscale_serve_url().unwrap_or_default();
        let safe_cmd_val = |v: &str| -> std::result::Result<String, String> {
            if v.chars()
                .any(|c| matches!(c, '\r' | '\n' | '"' | '%' | '&' | '|'))
            {
                Err("Startup launcher configuration contains unsafe batch characters".into())
            } else {
                Ok(v.to_string())
            }
        };
        let launcher_result: std::result::Result<String, String> = (|| {
            let h = safe_cmd_val(&host)?;
            let d_dir = safe_cmd_val(&data_dir.display().to_string())?;
            let db = safe_cmd_val(&db_path.display().to_string())?;
            let tf = safe_cmd_val(&token_file.display().to_string())?;
            let kh = safe_cmd_val(&known_hosts_file.display().to_string())?;
            let ld = safe_cmd_val(&log_dir.display().to_string())?;
            let b = safe_cmd_val(&bin.display().to_string())?;
            let mut s = format!(
                "@echo off\r\nset \"OXIDITE_HOST={h}\"\r\nset \"OXIDITE_PORT={port}\"\r\nset \"OXIDITE_DATA_DIR={d_dir}\"\r\nset \"OXIDITE_DB_PATH={db}\"\r\nset \"OXIDITE_TOKEN_FILE={tf}\"\r\nset \"OXIDITE_KNOWN_HOSTS={kh}\"\r\nset \"OXIDITE_LOG_DIR={ld}\"\r\nset \"OXIDITE_IDLE_SUSPEND_SECS=21600\"\r\n"
            );
            if !allowed_origins.is_empty() {
                let ao = safe_cmd_val(&allowed_origins)?;
                s.push_str(&format!("set \"OXIDITE_ALLOWED_ORIGINS={ao}\"\r\n"));
            }
            s.push_str(&format!("\"{b}\"\r\n"));
            Ok(s)
        })();
        let launcher = match launcher_result {
            Ok(s) => s,
            Err(err) => {
                let mut st = query_startup_task_blocking();
                st.error = Some(err);
                return st;
            }
        };
        if let Err(e) = std::fs::write(&launcher_path, launcher) {
            let mut st = query_startup_task_blocking();
            st.error = Some(format!("Failed to write startup launcher: {e}"));
            return st;
        }

        let xml_path = data_dir.join("oxidite-gateway-task.xml");
        let user_id = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
            (Ok(dom), Ok(usr)) if !dom.is_empty() && !usr.is_empty() => format!("{dom}\\{usr}"),
            (_, Ok(usr)) if !usr.is_empty() => usr,
            _ => String::new(),
        };
        let principal_user = if user_id.is_empty() {
            String::new()
        } else {
            format!("<UserId>{}</UserId>", xml_escape(&user_id))
        };
        let cmd_arg = format!("/c \"{}\"", launcher_path.display());
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/2004/02/mit/task">
  <Triggers><LogonTrigger><Enabled>true</Enabled>{principal_user}</LogonTrigger></Triggers>
  <Principals><Principal id="Author">{principal_user}<LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled><Hidden>true</Hidden>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure><Interval>PT1M</Interval><Count>999</Count></RestartOnFailure>
  </Settings>
  <Actions Context="Author"><Exec><Command>cmd.exe</Command><Arguments>{}</Arguments></Exec></Actions>
</Task>
"#,
            xml_escape(&cmd_arg),
        );
        let mut utf16_bytes = Vec::with_capacity(2 + xml.len() * 2);
        utf16_bytes.extend_from_slice(&[0xFF, 0xFE]);
        for unit in xml.encode_utf16() {
            utf16_bytes.extend_from_slice(&unit.to_le_bytes());
        }
        if let Err(e) = std::fs::write(&xml_path, utf16_bytes) {
            let mut st = query_startup_task_blocking();
            st.error = Some(format!("Failed to write Scheduled Task XML: {e}"));
            return st;
        }
        let xml_str = xml_path.to_string_lossy().into_owned();
        let reg_res = run_capture(
            "schtasks.exe",
            &[
                "/Create",
                "/TN",
                SCHEDULED_TASK_NAME,
                "/XML",
                &xml_str,
                "/F",
            ],
        );
        let mut refreshed = query_startup_task_blocking();
        if let Ok((false, _, stderr)) = reg_res {
            refreshed.error = Some(clean_cmd_error(&stderr));
        } else if let Err(e) = reg_res {
            refreshed.error = Some(e);
        }
        refreshed
    }
}

/// Shows a path in the file manager. Files are selected or their folder opened, never run.
pub fn reveal_in_file_manager(path: &std::path::Path) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Cannot open path: {e}"))?;
    #[cfg(windows)]
    let mut cmd = {
        let mut cmd = hidden_command("explorer.exe");
        if meta.is_dir() {
            cmd.arg(path);
        } else {
            let mut select = std::ffi::OsString::from("/select,");
            select.push(path);
            cmd.arg(select);
        }
        cmd
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let _ = meta;
        // `-R` reveals: a bare `open` would launch `.app` bundles.
        let mut cmd = hidden_command("open");
        cmd.arg("-R").arg(path);
        cmd
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let folder = if meta.is_dir() {
            path
        } else {
            path.parent().ok_or("Path has no parent folder")?
        };
        let mut cmd = hidden_command("xdg-open");
        cmd.arg(folder);
        cmd
    };
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("Failed to open file manager: {e}"))
}

pub fn open_url_in_default_browser(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("Only http:// and https:// URLs are permitted.".into());
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c == '"' || c == '\'')
    {
        return Err("URL contains invalid control or quote characters.".into());
    }

    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::{null, null_mut};

        #[link(name = "shell32")]
        unsafe extern "system" {
            fn ShellExecuteW(
                hwnd: *mut std::ffi::c_void,
                lp_operation: *const u16,
                lp_file: *const u16,
                lp_parameters: *const u16,
                lp_directory: *const u16,
                n_show_cmd: i32,
            ) -> isize;
        }
        let op: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
        let target: Vec<u16> = OsStr::new(trimmed).encode_wide().chain(Some(0)).collect();
        let code =
            unsafe { ShellExecuteW(null_mut(), op.as_ptr(), target.as_ptr(), null(), null(), 1) };
        if code <= 32 {
            return Err(format!("ShellExecuteW failed with code {code}"));
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        hidden_command("open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| format!("Failed to open browser: {e}"))?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        hidden_command("xdg-open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| format!("Failed to open browser: {e}"))?;
        Ok(())
    }
}

/// Plays audio or video fetched from the gateway in the system player.
pub fn open_media(remote_path: &str, bytes: &[u8]) -> std::io::Result<()> {
    if !crate::file_editor::is_media(remote_path) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let tmp = std::env::temp_dir();
    if let Ok(entries) = std::fs::read_dir(&tmp) {
        let cutoff = std::time::SystemTime::now() - Duration::from_secs(3600);
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("oxidite-media-")
                && let Ok(meta) = entry.metadata()
                && meta.modified().is_ok_and(|m| m < cutoff)
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    // The remote name is not reused: only its allowlisted extension.
    let extension = remote_path.rsplit('.').next().unwrap_or_default();
    let path = tmp.join(format!(
        "oxidite-media-{}.{}",
        uuid::Uuid::new_v4(),
        extension.to_ascii_lowercase()
    ));
    std::fs::write(&path, bytes)?;
    let program = if cfg!(windows) {
        "explorer.exe"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _child = hidden_command(program)
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}
