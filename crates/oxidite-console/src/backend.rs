//! Pure-Rust host controller backend for native `oxidite-console` (zero WebView2 / zero WebKitGTK).

use std::io::{Read, Write};
#[cfg(feature = "embedded-gateway")]
use std::net::{IpAddr, Ipv4Addr};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(feature = "embedded-gateway")]
use oxidite_server::runner::{RunningGateway, start_from_env};
use serde::{Deserialize, Serialize};

use crate::tailscale_install::{InstallPlan, Os, plan_tailscale_install};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;

const DEFAULT_GATEWAY_HOST: &str = "127.0.0.1";
const DEFAULT_GATEWAY_PORT: u16 = 3030;
#[cfg_attr(not(windows), allow(dead_code))]
const SCHEDULED_TASK_NAME: &str = "OxiditeGateway";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct ConsoleConfigInfo {
    pub gateway_url: String,
    pub remote_url: Option<String>,
    pub default_token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticCheck {
    pub id: String,
    pub title: String,
    pub status: String, // "ok" | "warn" | "error"
    pub summary: String,
    pub detail: String,
    pub fix_id: Option<String>,
    pub fix_label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticsReport {
    pub gateway_url: String,
    pub gateway_running: bool,
    pub remote_url: Option<String>,
    pub checks: Vec<DiagnosticCheck>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FixActionResult {
    pub ok: bool,
    pub message: String,
    pub output: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartupTaskState {
    pub task_name: String,
    pub exists: bool,
    pub enabled: bool,
    pub raw_state: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrerequisiteStatus {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub version: Option<String>,
    /// Package manager the console would use here (for example `winget`, `Homebrew`), if any.
    pub install_method: Option<String>,
    /// The command that would run, or why automatic installation is unavailable.
    pub install_command: String,
    pub required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrerequisitesReport {
    pub installer_available: bool,
    pub items: Vec<PrerequisiteStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhoneAccessStatus {
    pub gateway_running: bool,
    pub gateway_url: String,
    pub tailscale_installed: bool,
    pub tailscale_logged_in: bool,
    pub tailscale_dns_name: Option<String>,
    pub tailscale_serve_url: Option<String>,
    pub funnel_active: bool,
    pub ready: bool,
    pub next_step: String,
    pub dns_admin_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnablePhoneAccessResult {
    pub ok: bool,
    pub message: String,
    pub remote_url: Option<String>,
    pub needs_https_certs: bool,
    pub dns_admin_url: String,
    pub output: String,
    pub status: PhoneAccessStatus,
}

pub(crate) struct ConsoleRuntimeState {
    #[cfg(feature = "embedded-gateway")]
    runtime: tokio::runtime::Runtime,
    #[cfg(feature = "embedded-gateway")]
    embedded: Arc<Mutex<Option<RunningGateway>>>,
    managed_token: Arc<Mutex<Option<String>>>,
}

impl ConsoleRuntimeState {
    pub(crate) fn new() -> Self {
        #[cfg(feature = "embedded-gateway")]
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .expect("failed to start console async runtime");
        Self {
            #[cfg(feature = "embedded-gateway")]
            runtime,
            #[cfg(feature = "embedded-gateway")]
            embedded: Arc::new(Mutex::new(None)),
            managed_token: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn shutdown_embedded(&self) {
        #[cfg(feature = "embedded-gateway")]
        if let Ok(mut guard) = self.embedded.lock()
            && let Some(gw) = guard.take()
        {
            self.runtime.block_on(gw.shutdown());
        }
    }

    pub(crate) fn current_token(&self) -> Option<String> {
        if let Ok(g) = self.managed_token.lock()
            && let Some(t) = g.clone()
        {
            return Some(t);
        }
        std::env::var("OXIDITE_DEVICE_TOKEN")
            .ok()
            .or_else(|| std::env::var("OXIDITE_TOKEN").ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(read_persisted_gateway_token)
    }
}

fn oxidite_data_dir() -> PathBuf {
    let user_home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(user_home).join(".oxidite")
}

fn gateway_token_file_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("OXIDITE_TOKEN_FILE")
        && !explicit.trim().is_empty()
    {
        return PathBuf::from(explicit.trim());
    }
    oxidite_data_dir().join("gateway.token")
}

fn read_persisted_gateway_token() -> Option<String> {
    let path = gateway_token_file_path();
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.len() >= 16 && !trimmed.chars().any(char::is_control) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn fill_os_random(buf: &mut [u8]) -> Result<(), String> {
    #[cfg(windows)]
    {
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
        #[link(name = "bcrypt")]
        unsafe extern "system" {
            fn BCryptGenRandom(
                h_algorithm: *mut std::ffi::c_void,
                pb_buffer: *mut u8,
                cb_buffer: u32,
                dw_flags: u32,
            ) -> i32;
        }
        let len = u32::try_from(buf.len()).map_err(|_| "buffer too large".to_string())?;
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                buf.as_mut_ptr(),
                len,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status == 0 {
            Ok(())
        } else {
            Err(format!(
                "BCryptGenRandom failed with NTSTATUS 0x{status:08x}"
            ))
        }
    }
    #[cfg(not(windows))]
    {
        let mut f = std::fs::File::open("/dev/urandom")
            .map_err(|e| format!("failed to open /dev/urandom: {e}"))?;
        f.read_exact(buf)
            .map_err(|e| format!("failed to read /dev/urandom: {e}"))
    }
}

fn generate_csprng_gateway_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    fill_os_random(&mut bytes)?;
    let mut out = String::with_capacity(4 + 64);
    out.push_str("oxg_");
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

fn restrict_console_token_permissions(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    {
        if let Ok(user) = std::env::var("USERNAME")
            && !user.trim().is_empty()
        {
            let principal = match std::env::var("USERDOMAIN")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                Some(dom) => format!("{dom}\\{}", user.trim()),
                None => user.trim().to_string(),
            };
            let grant = format!("{principal}:(F)");
            let _ = run_capture(
                "icacls.exe",
                &[
                    path.to_string_lossy().as_ref(),
                    "/inheritance:r",
                    "/grant:r",
                    &grant,
                ],
            );
        }
    }
}

fn load_or_create_gateway_token() -> Result<String, String> {
    if let Some(existing) = read_persisted_gateway_token() {
        return Ok(existing);
    }
    let path = gateway_token_file_path();
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        // Only newly created directories get 0700; an existing parent keeps its mode.
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        let _ = builder.create(parent);
    }
    let token = generate_csprng_gateway_token()?;
    let mut nonce = [0u8; 8];
    let _ = fill_os_random(&mut nonce);
    let mut nonce_hex = String::with_capacity(16);
    for b in nonce {
        use std::fmt::Write;
        let _ = write!(&mut nonce_hex, "{b:02x}");
    }
    let tmp_name = format!(".gateway.{}.{}.tmp", std::process::id(), nonce_hex);
    let tmp_path = path.with_file_name(tmp_name);
    {
        use std::io::Write as _;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp_path)
            .map_err(|e| format!("failed to write token file: {e}"))?;
        f.write_all(format!("{token}\n").as_bytes())
            .map_err(|e| format!("failed to write token file: {e}"))?;
    }
    restrict_console_token_permissions(&tmp_path);
    if path.exists() {
        restrict_console_token_permissions(&path);
    }
    if let Err(e) = std::fs::rename(&tmp_path, &path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("failed to persist token file: {e}"));
    }
    restrict_console_token_permissions(&path);
    Ok(token)
}

fn gateway_host_port() -> (String, u16) {
    let host = std::env::var("OXIDITE_HOST")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("tauri.localhost"))
        .unwrap_or_else(|| DEFAULT_GATEWAY_HOST.to_string());

    let port = std::env::var("OXIDITE_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .unwrap_or(DEFAULT_GATEWAY_PORT);

    (host, port)
}

fn connect_host_for_gateway(host: &str) -> String {
    let trimmed = host.trim().trim_matches(['[', ']']);
    if trimmed.eq_ignore_ascii_case("localhost") || trimmed == "0.0.0.0" {
        "127.0.0.1".to_string()
    } else if trimmed == "::" {
        "::1".to_string()
    } else {
        trimmed.to_string()
    }
}

fn format_host_port(host: &str, port: u16) -> String {
    let clean = host.trim().trim_matches(['[', ']']);
    if clean.contains(':') {
        format!("[{clean}]:{port}")
    } else {
        format!("{clean}:{port}")
    }
}

pub(crate) fn gateway_base_url() -> String {
    let (host, port) = gateway_host_port();
    let connect = connect_host_for_gateway(&host);
    format!("http://{}", format_host_port(&connect, port))
}

const CMD_FAST_TIMEOUT: Duration = Duration::from_secs(12);
const CMD_TAILSCALE_ACTION_TIMEOUT: Duration = Duration::from_secs(45);
// Installs may wait on a polkit/UAC prompt and a download.
const CMD_INSTALL_TIMEOUT: Duration = Duration::from_secs(300);

/// Builds a hidden child command with all sensitive Oxidite secret env vars stripped
/// so third-party utilities (`tailscale`, `winget`, `schtasks`, `icacls`, `reg`) never inherit secrets.
fn hidden_command(program: &str) -> Command {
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
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn run_capture(program: &str, args: &[&str]) -> Result<(bool, String, String), String> {
    run_capture_timeout(program, args, CMD_FAST_TIMEOUT)
}

/// Runs an external command with a hard wall-clock timeout and concurrent stdout/stderr draining
/// (prevents pipe-buffer deadlocks and forever-hung diagnostics/installs).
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

/// Minimal zero-dependency HTTP/1.1 GET probe against loopback gateway endpoints.
pub(crate) fn probe_gateway_http(path: &str) -> Result<(u16, String), String> {
    let (host, port) = gateway_host_port();
    let connect_host = connect_host_for_gateway(&host);
    let addr_text = format_host_port(&connect_host, port);
    let addr: SocketAddr = addr_text
        .parse()
        .map_err(|e| format!("Invalid gateway address {addr_text}: {e}"))?;

    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(900))
        .map_err(|e| format!("TCP connect failed ({addr}): {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1200)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(900)));

    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nUser-Agent: oxidite-console\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("Write failed: {e}"))?;

    let mut buf = Vec::with_capacity(512);
    let _ = stream.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let status_line = text.lines().next().unwrap_or("");
    let code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("Malformed HTTP response from {path}"))?;

    Ok((code, status_line.to_string()))
}

/// Checks `/ws` endpoint reachability via raw HTTP upgrade handshake probe.
fn probe_gateway_ws_endpoint() -> Result<u16, String> {
    let (host, port) = gateway_host_port();
    let connect_host = connect_host_for_gateway(&host);
    let addr_text = format_host_port(&connect_host, port);
    let addr: SocketAddr = addr_text
        .parse()
        .map_err(|e| format!("Invalid address: {e}"))?;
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
    let head = String::from_utf8_lossy(&buf[..n]);
    head.lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| "No HTTP status from /ws".to_string())
}

fn find_oxidited_binary() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("OXIDITE_GATEWAY_BIN") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Some(p);
        }
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(if cfg!(windows) {
            "oxidited.exe"
        } else {
            "oxidited"
        });
        if sibling.is_file() {
            return Some(sibling);
        }
    }

    #[cfg(windows)]
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let installed = PathBuf::from(local_app)
            .join("Oxidite")
            .join("bin")
            .join("oxidited.exe");
        if installed.is_file() {
            return Some(installed);
        }
    }

    let bin = if cfg!(windows) {
        "oxidited.exe"
    } else {
        "oxidited"
    };
    if run_capture(if cfg!(windows) { "where.exe" } else { "which" }, &[bin])
        .map(|(ok, _, _)| ok)
        .unwrap_or(false)
    {
        return Some(PathBuf::from(bin));
    }

    None
}

pub(crate) fn start_gateway_with_state(state: &ConsoleRuntimeState) -> FixActionResult {
    if probe_gateway_http("/health")
        .map(|(c, _)| c == 200)
        .unwrap_or(false)
    {
        return FixActionResult {
            ok: true,
            message: "Gateway is already running.".to_string(),
            output: gateway_base_url(),
        };
    }

    if let Some(bin) = find_oxidited_binary() {
        let (host, port) = gateway_host_port();
        let user_home = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .unwrap_or_else(|_| ".".to_string());
        let data_dir = PathBuf::from(&user_home).join(".oxidite");
        let _ = std::fs::create_dir_all(&data_dir);
        let db_path = data_dir.join("oxidite.db");

        // Always ensure gateway.token exists on disk so console and oxidited share the exact same
        // persisted token via OXIDITE_TOKEN_FILE without leaking secrets into child env blocks.
        let token = match load_or_create_gateway_token() {
            Ok(t) => t,
            Err(e) => {
                return FixActionResult {
                    ok: false,
                    message: format!("Failed to initialize persistent gateway token: {e}"),
                    output: String::new(),
                };
            }
        };
        let token_file = gateway_token_file_path();
        let known_hosts_file = data_dir.join("known_hosts");

        let mut cmd = Command::new(&bin);
        cmd.env("OXIDITE_HOST", &host)
            .env("OXIDITE_PORT", port.to_string())
            .env("OXIDITE_DB_PATH", db_path.to_string_lossy().as_ref())
            .env("OXIDITE_TOKEN_FILE", token_file.to_string_lossy().as_ref())
            .env(
                "OXIDITE_KNOWN_HOSTS",
                known_hosts_file.to_string_lossy().as_ref(),
            )
            .env("OXIDITE_IDLE_SUSPEND_SECS", "21600")
            // Do not pass master secret via process environment block; oxidited reads OXIDITE_TOKEN_FILE directly.
            .env_remove("OXIDITE_TOKEN")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        if let Some(remote_url) = detect_tailscale_serve_url() {
            cmd.env("OXIDITE_ALLOWED_ORIGINS", remote_url);
        }

        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);

        match cmd.spawn() {
            Ok(_) => {
                for _ in 0..25 {
                    if probe_gateway_http("/health")
                        .map(|(c, _)| c == 200)
                        .unwrap_or(false)
                    {
                        if let Ok(mut guard) = state.managed_token.lock() {
                            *guard = Some(token);
                        }
                        return FixActionResult {
                            ok: true,
                            message: format!("Started oxidited at http://{host}:{port}."),
                            output: bin.display().to_string(),
                        };
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                return FixActionResult {
                    ok: false,
                    message: "Launched oxidited, but /health did not respond within 5s."
                        .to_string(),
                    output: format!("Binary: {}", bin.display()),
                };
            }
            Err(e) => {
                return FixActionResult {
                    ok: false,
                    message: format!("Failed to spawn {}: {e}", bin.display()),
                    output: String::new(),
                };
            }
        }
    }

    #[cfg(feature = "embedded-gateway")]
    {
        // Optional in-process fallback when compiled with `--features embedded-gateway`.
        let (host, port) = gateway_host_port();
        let ip: IpAddr = host.parse().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let addr = SocketAddr::new(ip, port);
        match state.runtime.block_on(start_from_env(Some(addr))) {
            Ok(gw) => {
                let tok = gw.token.clone();
                let bound = gw.addr;
                if let Ok(mut guard) = state.embedded.lock() {
                    *guard = Some(gw);
                }
                if let Ok(mut tguard) = state.managed_token.lock() {
                    *tguard = Some(tok);
                }
                FixActionResult {
                    ok: true,
                    message: format!("Started embedded gateway at http://{bound}."),
                    output: "in-process oxidite-server".to_string(),
                }
            }
            Err(e) => FixActionResult {
                ok: false,
                message: format!("Failed to start gateway: {e}"),
                output: String::new(),
            },
        }
    }

    #[cfg(not(feature = "embedded-gateway"))]
    FixActionResult {
        ok: false,
        message: "Could not locate oxidited.exe next to oxidite-console.exe or in PATH."
            .to_string(),
        output: "Install Oxidite via the MSI or place oxidited.exe in the same directory."
            .to_string(),
    }
}

/// Sends a loopback authenticated `POST /api/admin/shutdown` so `oxidited` runs its graceful
/// cleanup (SQLite WAL checkpoint + Postgres lease release) before exiting.
fn request_graceful_gateway_shutdown(token: &str) -> bool {
    let (host, port) = gateway_host_port();
    let connect_host = connect_host_for_gateway(&host);
    let Ok(addr) = format_host_port(&connect_host, port).parse::<SocketAddr>() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(600)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(900)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(600)));
    let req = format!(
        "POST /api/admin/shutdown HTTP/1.1\r\nHost: {host}:{port}\r\nAuthorization: Bearer {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 128];
    let n = stream.read(&mut buf).unwrap_or(0);
    let line = String::from_utf8_lossy(&buf[..n]);
    line.lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .is_some_and(|code| (200..300).contains(&code))
}

fn wait_for_gateway_down(attempts: usize, step_ms: u64) -> bool {
    for _ in 0..attempts {
        if probe_gateway_http("/health")
            .map(|(c, _)| c != 200)
            .unwrap_or(true)
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(step_ms));
    }
    false
}

pub(crate) fn stop_gateway_with_state(state: &ConsoleRuntimeState) -> FixActionResult {
    #[cfg(feature = "embedded-gateway")]
    if let Ok(mut guard) = state.embedded.lock()
        && let Some(gw) = guard.take()
    {
        state.runtime.block_on(gw.shutdown());
        return FixActionResult {
            ok: true,
            message: "Stopped embedded oxidite-server gateway.".to_string(),
            output: String::new(),
        };
    }

    // 1. Try graceful HTTP shutdown first so SQLite WAL checkpoints and leases release cleanly.
    if let Some(tok) = state.current_token()
        && request_graceful_gateway_shutdown(&tok)
        && wait_for_gateway_down(15, 200)
    {
        return FixActionResult {
            ok: true,
            message: "Gracefully stopped oxidited gateway (WAL checkpointed).".to_string(),
            output: String::new(),
        };
    }

    #[cfg(windows)]
    {
        // 2. Try non-forced termination before falling back to /F.
        if let Ok((true, _, _)) = run_capture("taskkill.exe", &["/IM", "oxidited.exe"])
            && wait_for_gateway_down(8, 200)
        {
            return FixActionResult {
                ok: true,
                message: "Stopped oxidited gateway process cleanly.".to_string(),
                output: String::new(),
            };
        }

        // 3. Last resort: forced termination.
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
        match run_capture("pkill", &["-TERM", "oxidited"]) {
            Ok((ok, out, err)) => {
                if ok {
                    let _ = wait_for_gateway_down(8, 200);
                }
                FixActionResult {
                    ok,
                    message: if ok {
                        "Stopped oxidited gateway process.".to_string()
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

/// Parses `tailscale serve status --json` to extract the real `https://<machine>.ts.net` URL.
pub(crate) fn detect_tailscale_serve_url() -> Option<String> {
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
    for (host_port, _cfg) in web {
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

const TAILSCALE_DNS_ADMIN_URL: &str = "https://login.tailscale.com/admin/dns";

/// Returns true if Tailscale Funnel (public internet exposure) is unexpectedly active.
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

pub(crate) fn inspect_phone_access_status() -> PhoneAccessStatus {
    let gw_url = gateway_base_url();
    let gateway_running = probe_gateway_http("/health")
        .map(|(c, _)| c == 200)
        .unwrap_or(false);

    let tailscale_installed = run_capture(&tailscale_program(), &["version"])
        .map(|(ok, _, _)| ok)
        .unwrap_or(false);

    let mut tailscale_logged_in = false;
    let mut tailscale_dns_name: Option<String> = None;

    if tailscale_installed
        && let Ok((true, out, _)) = run_capture(&tailscale_program(), &["status", "--json"])
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&out)
    {
        let backend_state = val
            .get("BackendState")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        tailscale_logged_in = backend_state == "Running";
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

    let next_step = if !tailscale_installed {
        "install_tailscale"
    } else if !tailscale_logged_in {
        "login_tailscale"
    } else if funnel_active || tailscale_serve_url.is_none() {
        "enable_serve"
    } else if !gateway_running {
        "start_gateway"
    } else {
        "ready"
    }
    .to_string();

    PhoneAccessStatus {
        gateway_running,
        gateway_url: gw_url,
        tailscale_installed,
        tailscale_logged_in,
        tailscale_dns_name,
        tailscale_serve_url,
        funnel_active,
        ready,
        next_step,
        dns_admin_url: TAILSCALE_DNS_ADMIN_URL.to_string(),
    }
}

/// Masks a secret token for safe display while preserving its 4-character prefix (e.g. `oxg_`).
pub(crate) fn mask_token(token: &str) -> String {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 4 {
        return "•".repeat(chars.len());
    }
    let prefix: String = chars[..4].iter().collect();
    let dots = "•".repeat((chars.len() - 4).clamp(8, 28));
    format!("{prefix}{dots}")
}

fn extract_tailscale_login_url(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|w| w.starts_with("https://login.tailscale.com/"))
        .map(|u| {
            u.trim_end_matches(['.', ',', ';', ')', '"', '\''])
                .to_string()
        })
}

fn inspect_tailscale_json_state() -> (Option<String>, Option<String>, Vec<String>) {
    let Ok((true, json_out, _)) = run_capture(&tailscale_program(), &["status", "--json"]) else {
        return (None, None, Vec::new());
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&json_out) else {
        return (None, None, Vec::new());
    };
    let backend_state = val
        .get("BackendState")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let auth_url = val
        .get("AuthURL")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let health = val
        .get("Health")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    (backend_state, auth_url, health)
}

#[cfg(windows)]
fn find_tailscale_tray_exe() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from(r"C:\Program Files\Tailscale\tailscale-ipn.exe"),
        PathBuf::from(r"C:\Program Files (x86)\Tailscale\tailscale-ipn.exe"),
    ];
    if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
        return Some(found);
    }
    if let Ok((true, out, _)) = run_capture("where.exe", &["tailscale"]) {
        for line in out.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(tray) = PathBuf::from(trimmed)
                .parent()
                .map(|dir| dir.join("tailscale-ipn.exe"))
                .filter(|p| p.is_file())
            {
                return Some(tray);
            }
        }
    }
    None
}

#[cfg(windows)]
fn is_tailscale_tray_running() -> bool {
    run_capture(
        "tasklist",
        &["/FI", "IMAGENAME eq tailscale-ipn.exe", "/NH"],
    )
    .map(|(ok, out, _)| ok && out.to_ascii_lowercase().contains("tailscale-ipn.exe"))
    .unwrap_or(false)
}

fn ensure_tailscale_tray_and_service_blocking(logs: &mut Vec<String>) {
    #[cfg(windows)]
    {
        if !is_tailscale_tray_running() {
            if let Some(ipn) = find_tailscale_tray_exe() {
                match Command::new(&ipn).spawn() {
                    Ok(_) => logs.push(format!("Launched Tailscale tray app ({}).", ipn.display())),
                    Err(e) => logs.push(format!(
                        "Could not launch Tailscale tray app ({}): {e}",
                        ipn.display()
                    )),
                }
            } else {
                logs.push("Tailscale tray executable (tailscale-ipn.exe) was not found.".into());
            }
        }
        if !inspect_phone_access_status().tailscale_logged_in
            && let Ok((ok, out, err)) =
                run_capture_timeout("sc.exe", &["start", "Tailscale"], Duration::from_secs(5))
        {
            let combined = combine_out_err(&out, &err);
            if ok && !combined.trim().is_empty() {
                logs.push(combined);
            }
        }
        for _ in 0..10 {
            if inspect_phone_access_status().tailscale_logged_in {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    #[cfg(not(windows))]
    let _ = logs;
}

/// Ensures the Tailscale tray/daemon is running and authenticated, then verifies `BackendState == "Running"`.
pub(crate) fn ensure_tailscale_connected_blocking() -> (bool, String, String, PhoneAccessStatus) {
    let mut logs = Vec::new();
    let initial = inspect_phone_access_status();
    if !initial.tailscale_installed {
        return (
            false,
            "Tailscale is not installed yet. Install Tailscale from Prerequisites first.".into(),
            String::new(),
            initial,
        );
    }

    ensure_tailscale_tray_and_service_blocking(&mut logs);
    let after_tray = inspect_phone_access_status();
    if after_tray.tailscale_logged_in {
        return (
            true,
            "Tailscale connected.".into(),
            logs.join("\n"),
            after_tray,
        );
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
        Err(e) => {
            logs.push(format!("tailscale up failed: {e}"));
        }
    }

    for _ in 0..4 {
        if inspect_phone_access_status().tailscale_logged_in {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }

    let final_st = inspect_phone_access_status();
    if final_st.tailscale_logged_in {
        return (
            true,
            "Tailscale connected.".into(),
            logs.join("\n"),
            final_st,
        );
    }

    let (backend_state, auth_url, health) = inspect_tailscale_json_state();
    if let Some(url) = auth_url.as_deref() {
        let _ = open_url_in_default_browser(url);
        logs.push(format!("Tailscale login required — opened browser: {url}"));
    }
    let state_label = backend_state.as_deref().unwrap_or("Unknown");
    if !health.is_empty() {
        logs.push(format!(
            "Tailscale health ({state_label}): {}",
            health.join(" | ")
        ));
    }
    let msg = match state_label {
        "NeedsLogin" => {
            "Tailscale needs sign-in. Complete login in the opened browser window or Tailscale tray icon, then re-run checks."
                .into()
        }
        "NoState" => {
            "Tailscale tray/service started, but state is still NoState. Sign in from the Tailscale system tray icon or check your network connection."
                .into()
        }
        other => {
            format!("Tailscale is still '{other}' (not Running). Check the Tailscale tray icon or output below.")
        }
    };
    (false, msg, logs.join("\n"), final_st)
}

/// 1-click guided private Tailnet setup:
/// 1. Ensures Tailscale is installed and signed in.
/// 2. Enables `tailscale serve --bg <port>` (strictly private tailnet HTTPS).
/// 3. Resets Tailscale Funnel if unexpectedly enabled (never exposes gateway publicly).
/// 4. Ensures `oxidited` is running with the detected `https://<machine>.ts.net` origin allowed.
pub(crate) fn enable_phone_access_with_state(
    state: &ConsoleRuntimeState,
) -> EnablePhoneAccessResult {
    let mut logs = Vec::new();
    let initial = inspect_phone_access_status();

    if !initial.tailscale_installed {
        return EnablePhoneAccessResult {
            ok: false,
            message:
                "Tailscale is not installed yet. Install Tailscale from Setup Prerequisites first."
                    .into(),
            remote_url: None,
            needs_https_certs: false,
            dns_admin_url: TAILSCALE_DNS_ADMIN_URL.into(),
            output: String::new(),
            status: initial,
        };
    }

    if !initial.tailscale_logged_in {
        let (ts_ok, ts_msg, ts_out, ts_st) = ensure_tailscale_connected_blocking();
        if !ts_out.trim().is_empty() {
            logs.push(ts_out);
        }
        if !ts_ok {
            return EnablePhoneAccessResult {
                ok: false,
                message: ts_msg,
                remote_url: ts_st.tailscale_serve_url.clone(),
                needs_https_certs: false,
                dns_admin_url: TAILSCALE_DNS_ADMIN_URL.into(),
                output: logs.join("\n"),
                status: ts_st,
            };
        }
    } else {
        ensure_tailscale_tray_and_service_blocking(&mut logs);
    }

    // Enable private tailnet Serve HTTPS on the gateway loopback port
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
                        "Enable MagicDNS and HTTPS Certificates once in your Tailscale DNS Admin Console, then click Retry."
                            .into()
                    } else if !combined.trim().is_empty() {
                        format!(
                            "Failed to enable Tailscale Serve HTTPS: {}",
                            clean_cmd_error(&combined)
                        )
                    } else {
                        "Failed to enable Tailscale Serve HTTPS.".into()
                    },
                    remote_url: st.tailscale_serve_url.clone(),
                    needs_https_certs: needs_certs,
                    dns_admin_url: TAILSCALE_DNS_ADMIN_URL.into(),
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
                remote_url: st.tailscale_serve_url.clone(),
                needs_https_certs: false,
                dns_admin_url: TAILSCALE_DNS_ADMIN_URL.into(),
                output: logs.join("\n"),
                status: st,
            };
        }
    }

    // Safety invariant: keep Oxidite strictly on the private Tailnet (never public Funnel).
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

    // Ensure gateway is running with the newly detected OXIDITE_ALLOWED_ORIGINS.
    let remote_url = detect_tailscale_serve_url();
    if !initial.gateway_running {
        let start_res = start_gateway_with_state(state);
        logs.push(start_res.message);
    } else if serve_was_missing && remote_url.is_some() {
        // Restart managed gateway cleanly so its OriginPolicy picks up the new `https://<machine>.ts.net` origin.
        let _ = stop_gateway_with_state(state);
        let start_res = start_gateway_with_state(state);
        logs.push(format!("Reloaded gateway origins: {}", start_res.message));
    }

    // If Windows logon task already exists, refresh its start-oxidited.cmd with the active Tailscale origin.
    #[cfg(windows)]
    {
        let st_task = query_startup_task_blocking();
        if st_task.exists {
            let _ = register_startup_task_blocking();
        }
    }

    let final_status = inspect_phone_access_status();
    let ok = final_status.ready;
    let message = if ok {
        format!(
            "Private phone access is live at {}. Scan the QR code below with your phone.",
            final_status
                .tailscale_serve_url
                .as_deref()
                .unwrap_or("your Tailscale URL")
        )
    } else {
        "Tailscale Serve enabled, but waiting for gateway or Tailscale HTTPS URL to report ready."
            .into()
    };

    EnablePhoneAccessResult {
        ok,
        message,
        remote_url: final_status.tailscale_serve_url.clone(),
        needs_https_certs: false,
        dns_admin_url: TAILSCALE_DNS_ADMIN_URL.into(),
        output: logs.join("\n"),
        status: final_status,
    }
}

#[allow(dead_code)]
fn parse_reg_pv_value(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("pv") {
            let mut parts = rest.split_whitespace();
            let _reg_type = parts.next()?;
            let val = parts.next()?.trim();
            if !val.is_empty() && val != "0.0.0.0" {
                return Some(val.to_string());
            }
        }
    }
    None
}

/// Locates an executable. GUI launches (Finder, desktop launchers) get a minimal `PATH`, so also
/// look in the usual Homebrew, sbin and snap directories.
fn find_program(name: &str) -> Option<String> {
    #[cfg(windows)]
    {
        // `winget` is an app-execution alias that is not a regular file; ask it directly.
        run_capture(name, &["--version"])
            .ok()
            .filter(|(ok, _, _)| *ok)
            .map(|_| name.to_string())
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

/// Path of the `tailscale` CLI. The macOS app (also installed by `brew install --cask
/// tailscale-app`) keeps it inside the bundle instead of on `PATH`.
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

/// How Tailscale would be installed on this machine, or why it cannot be done from the console.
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

/// Runs the confirmed plan step by step. Optional steps (for example setting the Linux operator)
/// never fail the install; the manual command is always included when something goes wrong.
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

pub(crate) fn run_diagnostics_blocking() -> DiagnosticsReport {
    let gw_url = gateway_base_url();
    let mut checks = Vec::new();

    // 1. Gateway check (/health, /ready, /ws)
    let health = probe_gateway_http("/health");
    let ready = probe_gateway_http("/ready");
    let ws = probe_gateway_ws_endpoint();
    let gw_running = health.as_ref().map(|(c, _)| *c == 200).unwrap_or(false);

    if gw_running {
        let ready_ok = ready.as_ref().map(|(c, _)| *c == 200).unwrap_or(false);
        let ws_code = ws.as_ref().copied().unwrap_or(0);
        let ws_ok = matches!(ws_code, 101 | 400 | 401 | 426);
        checks.push(DiagnosticCheck {
            id: "gateway".into(),
            title: "Oxidite Gateway".into(),
            status: if ready_ok && ws_ok {
                "ok".into()
            } else {
                "warn".into()
            },
            summary: if ready_ok {
                "Gateway is running and ready".into()
            } else {
                "Gateway /health is up, but /ready reported not ready".into()
            },
            detail: format!(
                "URL: {gw_url} · /health=200 · /ready={} · /ws={}",
                ready.map(|(c, _)| c.to_string()).unwrap_or_else(|e| e),
                ws.map(|c| c.to_string()).unwrap_or_else(|e| e),
            ),
            fix_id: None,
            fix_label: None,
        });
    } else {
        checks.push(DiagnosticCheck {
            id: "gateway".into(),
            title: "Oxidite Gateway".into(),
            status: "error".into(),
            summary: "Gateway is not reachable".into(),
            detail: format!(
                "URL: {gw_url} · {}",
                health.err().unwrap_or_else(|| "Non-200 status".into())
            ),
            fix_id: Some("start_gateway".into()),
            fix_label: Some("Start Gateway".into()),
        });
    }

    // 2. Tailscale CLI & Login
    let mut ts_logged_in = false;
    match run_capture(&tailscale_program(), &["version"]) {
        Ok((true, ver_out, _)) => {
            let ver = ver_out
                .lines()
                .next()
                .unwrap_or("installed")
                .trim()
                .to_string();
            match run_capture(&tailscale_program(), &["status", "--json"]) {
                Ok((true, status_json, _)) => {
                    let parsed: Option<serde_json::Value> = serde_json::from_str(&status_json).ok();
                    let backend_state = parsed
                        .as_ref()
                        .and_then(|v| v.get("BackendState"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("Unknown");
                    let dns_name = parsed
                        .as_ref()
                        .and_then(|v| v.get("Self"))
                        .and_then(|s| s.get("DNSName"))
                        .and_then(|d| d.as_str())
                        .unwrap_or("")
                        .trim_end_matches('.');

                    if backend_state == "Running" {
                        ts_logged_in = true;
                        checks.push(DiagnosticCheck {
                            id: "tailscale_cli".into(),
                            title: "Tailscale CLI & Login".into(),
                            status: "ok".into(),
                            summary: format!("Connected ({ver})"),
                            detail: if dns_name.is_empty() {
                                "BackendState: Running".into()
                            } else {
                                format!("MagicDNS: {dns_name}")
                            },
                            fix_id: None,
                            fix_label: None,
                        });
                    } else {
                        checks.push(DiagnosticCheck {
                            id: "tailscale_cli".into(),
                            title: "Tailscale CLI & Login".into(),
                            status: "warn".into(),
                            summary: format!(
                                "Tailscale installed ({ver}) but state is {backend_state}"
                            ),
                            detail: "Sign in to connect this machine to your tailnet.".into(),
                            fix_id: Some("connect_tailscale".into()),
                            fix_label: Some("Connect Tailscale".into()),
                        });
                    }
                }
                Ok((false, _, err)) => {
                    checks.push(DiagnosticCheck {
                        id: "tailscale_cli".into(),
                        title: "Tailscale CLI & Login".into(),
                        status: "warn".into(),
                        summary: format!("Tailscale {ver} is not connected"),
                        detail: if err.is_empty() {
                            "tailscale status returned error".into()
                        } else {
                            err
                        },
                        fix_id: Some("connect_tailscale".into()),
                        fix_label: Some("Connect Tailscale".into()),
                    });
                }
                Err(e) => {
                    checks.push(DiagnosticCheck {
                        id: "tailscale_cli".into(),
                        title: "Tailscale CLI & Login".into(),
                        status: "error".into(),
                        summary: "Failed to query Tailscale status".into(),
                        detail: e,
                        fix_id: Some("connect_tailscale".into()),
                        fix_label: Some("Connect Tailscale".into()),
                    });
                }
            }
        }
        _ => {
            let install_plan = tailscale_install_plan();
            checks.push(DiagnosticCheck {
                id: "tailscale_cli".into(),
                title: "Tailscale CLI & Login".into(),
                status: "error".into(),
                summary: "Tailscale CLI is not installed".into(),
                detail: match &install_plan {
                    Ok(plan) => format!(
                        "Install Tailscale to reach Oxidite securely over HTTPS from mobile. Runs: {}",
                        plan.display_command
                    ),
                    Err(why) => why.clone(),
                },
                fix_id: install_plan.as_ref().ok().map(|_| "install_tailscale".into()),
                fix_label: install_plan
                    .as_ref()
                    .ok()
                    .map(|plan| format!("Install Tailscale via {}", plan.method)),
            });
        }
    }

    // 3. Tailscale Serve Status
    let remote_url = if ts_logged_in {
        detect_tailscale_serve_url()
    } else {
        None
    };

    if let Some(ref url) = remote_url {
        checks.push(DiagnosticCheck {
            id: "tailscale_serve".into(),
            title: "Tailscale Serve (HTTPS)".into(),
            status: "ok".into(),
            summary: "Remote HTTPS proxy active".into(),
            detail: format!("Remote URL: {url}"),
            fix_id: None,
            fix_label: None,
        });
    } else if ts_logged_in {
        let (_, port) = gateway_host_port();
        checks.push(DiagnosticCheck {
            id: "tailscale_serve".into(),
            title: "Tailscale Serve (HTTPS)".into(),
            status: "warn".into(),
            summary: format!("Tailscale Serve is not forwarding port {port}"),
            detail: format!("Enable `tailscale serve --bg {port}` for remote phone access."),
            fix_id: Some("enable_tailscale_serve".into()),
            fix_label: Some("Enable Tailscale Serve".into()),
        });
    } else {
        checks.push(DiagnosticCheck {
            id: "tailscale_serve".into(),
            title: "Tailscale Serve (HTTPS)".into(),
            status: "warn".into(),
            summary: "Waiting for Tailscale login".into(),
            detail: "Connect Tailscale first, then enable Tailscale Serve.".into(),
            fix_id: None,
            fix_label: None,
        });
    }

    // 4. Native Rust GPU renderer
    checks.push(DiagnosticCheck {
        id: "renderer".into(),
        title: "Native Rust GPU Renderer".into(),
        status: "ok".into(),
        summary: "Active (eframe / egui GPU — zero WebView2)".into(),
        detail: "Console renders natively in Rust without Edge WebView2 or WebKitGTK.".into(),
        fix_id: None,
        fix_label: None,
    });

    DiagnosticsReport {
        gateway_url: gw_url,
        gateway_running: gw_running,
        remote_url,
        checks,
    }
}

pub(crate) fn fix_diagnostic_issue_with_state(
    issue_id: &str,
    state: &ConsoleRuntimeState,
) -> FixActionResult {
    match issue_id {
        "start_gateway" => start_gateway_with_state(state),
        "install_tailscale" => match tailscale_install_plan() {
            Ok(plan) => run_install_plan(&plan, "Tailscale"),
            Err(message) => FixActionResult {
                ok: false,
                message,
                output: String::new(),
            },
        },
        "connect_tailscale" => {
            let (ok, message, output, _st) = ensure_tailscale_connected_blocking();
            FixActionResult {
                ok,
                message,
                output,
            }
        }
        "enable_tailscale_serve" => {
            let res = enable_phone_access_with_state(state);
            FixActionResult {
                ok: res.ok,
                message: res.message,
                output: res.output,
            }
        }
        other => FixActionResult {
            ok: false,
            message: format!("Unknown diagnostic fix '{other}'"),
            output: String::new(),
        },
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

// ---------------------------------------------------------------------------
// Windows Scheduled Task (OxiditeGateway) — Real State Query & Toggle (No PowerShell Bypass)
// ---------------------------------------------------------------------------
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

fn clean_cmd_error(stderr: &str) -> String {
    let first = stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("System command failed (check user permissions).");
    first.chars().take(220).collect()
}

/// Renders the systemd user unit that starts the gateway at login.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn render_systemd_unit(bin: &std::path::Path, host: &str, port: u16) -> String {
    // systemd treats `%` specially and splits ExecStart on whitespace, so quote the path.
    let exec = bin.display().to_string().replace('%', "%%");
    format!(
        "[Unit]\nDescription=Oxidite Persistent Terminal Gateway\nAfter=network-online.target\n\n[Service]\nType=simple\nEnvironment=OXIDITE_HOST={host}\nEnvironment=OXIDITE_PORT={port}\nEnvironment=OXIDITE_IDLE_SUSPEND_SECS=21600\nExecStart=\"{exec}\"\nRestart=on-failure\nRestartSec=3\n\n[Install]\nWantedBy=default.target\n"
    )
}

/// Renders the macOS LaunchAgent plist that starts the gateway at login.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn render_launchd_plist(label: &str, bin: &std::path::Path, host: &str, port: u16) -> String {
    let bin_xml = xml_escape(&bin.to_string_lossy());
    let host_xml = xml_escape(host);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key><string>{label}</string>\n  <key>ProgramArguments</key><array><string>{bin_xml}</string></array>\n  <key>EnvironmentVariables</key><dict>\n    <key>OXIDITE_HOST</key><string>{host_xml}</string>\n    <key>OXIDITE_PORT</key><string>{port}</string>\n    <key>OXIDITE_IDLE_SUSPEND_SECS</key><string>21600</string>\n  </dict>\n  <key>RunAtLoad</key><true/>\n  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>\n</dict>\n</plist>\n"
    )
}

/// `systemctl is-enabled` reports a missing unit as "not-found" on stdout (exit 4) or via
/// "No such file" on stderr; neither is an error for the startup toggle, just "not registered".
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn is_systemd_not_found(stdout: &str, stderr: &str) -> bool {
    let err = stderr.to_ascii_lowercase();
    stdout.trim() == "not-found" || err.contains("not-found") || err.contains("no such file")
}

pub(crate) fn query_startup_task_blocking() -> StartupTaskState {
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
                            out_s
                        }
                    } else {
                        "Not registered".into()
                    },
                    error: if exists || is_systemd_not_found(&stdout, &stderr) {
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
        let exists = plist.as_ref().is_some_and(|p| p.is_file());
        if !exists {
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
            raw_state: if loaded {
                "Loaded".into()
            } else {
                "Disabled".into()
            },
            error: None,
        }
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        StartupTaskState {
            task_name: SCHEDULED_TASK_NAME.into(),
            exists: false,
            enabled: false,
            raw_state: "Unsupported OS".into(),
            error: Some("Automatic logon startup is not supported on this OS.".into()),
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
                    raw_state: if missing {
                        "Not registered".into()
                    } else {
                        "Error".into()
                    },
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

pub(crate) fn set_startup_task_enabled_blocking(enabled: bool) -> StartupTaskState {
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

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = enabled;
        query_startup_task_blocking()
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
                "Start-Process schtasks.exe -ArgumentList '/Change','/TN','{SCHEDULED_TASK_NAME}','{flag}' -Verb RunAs -Wait -WindowStyle Hidden"
            );
            let _ = run_capture("powershell.exe", &["-NoProfile", "-Command", &ps_arg]);
            toggle_res = Ok((true, String::new(), String::new()));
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

#[cfg_attr(not(any(windows, target_os = "macos", test)), allow(dead_code))]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub(crate) fn register_startup_task_blocking() -> StartupTaskState {
    #[cfg(target_os = "linux")]
    {
        const UNIT_NAME: &str = "oxidited.service";
        let Some(bin) = find_oxidited_binary() else {
            let mut st = query_startup_task_blocking();
            st.error = Some("Cannot register systemd user unit: oxidited binary not found.".into());
            return st;
        };
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return query_startup_task_blocking();
        };
        let unit_dir = home.join(".config/systemd/user");
        if let Err(e) = std::fs::create_dir_all(&unit_dir) {
            let mut st = query_startup_task_blocking();
            st.error = Some(format!("Failed to create systemd user dir: {e}"));
            return st;
        }
        let (host, port) = gateway_host_port();
        let unit = render_systemd_unit(&bin, &host, port);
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
        if let Err(e) = std::fs::create_dir_all(&agents_dir) {
            let mut st = query_startup_task_blocking();
            st.error = Some(format!("Failed to create LaunchAgents directory: {e}"));
            return st;
        }
        let (host, port) = gateway_host_port();
        let plist_path = agents_dir.join(format!("{LABEL}.plist"));
        let plist = render_launchd_plist(LABEL, &bin, &host, port);
        if let Err(e) = std::fs::write(&plist_path, plist) {
            let mut st = query_startup_task_blocking();
            st.error = Some(format!("Failed to write LaunchAgent plist: {e}"));
            return st;
        }
        set_startup_task_enabled_blocking(true)
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        query_startup_task_blocking()
    }

    #[cfg(windows)]
    {
        let Some(bin) = find_oxidited_binary() else {
            let mut st = query_startup_task_blocking();
            st.error = Some("Cannot register task: oxidited.exe not found.".into());
            return st;
        };
        let (host, port) = gateway_host_port();
        let user_home = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .unwrap_or_else(|_| ".".to_string());
        let data_dir = PathBuf::from(&user_home).join(".oxidite");
        let log_dir = data_dir.join("logs");
        let db_path = data_dir.join("oxidite.db");
        if let Err(e) = std::fs::create_dir_all(&log_dir) {
            let mut st = query_startup_task_blocking();
            st.error = Some(format!("Failed to prepare .oxidite directory: {e}"));
            return st;
        }

        // Write a plain .cmd launcher setting persistent DB, 6h idle timeout, and Tailscale Origin
        // (avoids PowerShell ExecutionPolicy bypass completely).
        let launcher_path = data_dir.join("start-oxidited.cmd");
        let token_file = gateway_token_file_path();
        let known_hosts_file = data_dir.join("known_hosts");
        let allowed_origins = detect_tailscale_serve_url().unwrap_or_default();
        let mut launcher = format!(
            "@echo off\r\nset \"OXIDITE_HOST={host}\"\r\nset \"OXIDITE_PORT={port}\"\r\nset \"OXIDITE_DB_PATH={}\"\r\nset \"OXIDITE_TOKEN_FILE={}\"\r\nset \"OXIDITE_KNOWN_HOSTS={}\"\r\nset \"OXIDITE_LOG_DIR={}\"\r\nset \"OXIDITE_IDLE_SUSPEND_SECS=21600\"\r\n",
            db_path.display(),
            token_file.display(),
            known_hosts_file.display(),
            log_dir.display(),
        );
        if !allowed_origins.is_empty() {
            launcher.push_str(&format!(
                "set \"OXIDITE_ALLOWED_ORIGINS={allowed_origins}\"\r\n"
            ));
        }
        launcher.push_str(&format!("\"{}\"\r\n", bin.display()));
        if let Err(e) = std::fs::write(&launcher_path, launcher) {
            let mut st = query_startup_task_blocking();
            st.error = Some(format!("Failed to write startup launcher: {e}"));
            return st;
        }

        // Register via schtasks /XML so ExecutionTimeLimit=PT0S (no 72h kill), battery-safe,
        // and automatic restart on failure (999 retries, 1 min interval) are enforced natively.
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
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      {principal_user}
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      {principal_user}
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>true</Hidden>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>999</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>cmd.exe</Command>
      <Arguments>{}</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
            xml_escape(&cmd_arg),
        );

        // Task Scheduler XML expects UTF-16LE with BOM.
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

// ---------------------------------------------------------------------------
// Prerequisites Check & User-Confirmed Installer (winget / Homebrew / Linux package manager)
// ---------------------------------------------------------------------------
pub(crate) fn check_prerequisites_blocking() -> PrerequisitesReport {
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
        installer_available: plan.is_ok(),
        items: vec![PrerequisiteStatus {
            id: "tailscale".into(),
            name: "Tailscale VPN & Serve (Private Phone Access)".into(),
            installed: ts_version.is_some(),
            version: ts_version,
            install_method,
            install_command,
            required: false,
        }],
    }
}

pub(crate) fn install_prerequisites_blocking(targets: &[String]) -> FixActionResult {
    let mut outputs = Vec::new();
    let mut all_ok = true;

    for t in targets {
        let res = match t.as_str() {
            "tailscale" => match tailscale_install_plan() {
                Ok(plan) => run_install_plan(&plan, "Tailscale"),
                Err(message) => FixActionResult {
                    ok: false,
                    message,
                    output: String::new(),
                },
            },
            _ => continue,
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
            "One or more prerequisite installations failed.".into()
        },
        output: outputs.join("\n\n"),
    }
}

// ---------------------------------------------------------------------------
// Injection-Safe Default Browser Launcher (Win32 ShellExecuteW)
// ---------------------------------------------------------------------------
pub(crate) fn open_url_in_default_browser(url: &str) -> Result<(), String> {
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

        const SW_SHOWNORMAL: i32 = 1;
        let op: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
        let target: Vec<u16> = OsStr::new(trimmed).encode_wide().chain(Some(0)).collect();

        let code = unsafe {
            ShellExecuteW(
                null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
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

// ---------------------------------------------------------------------------
// Native Host Controller Operations
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn write_clipboard_win32(text: &str) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;

    const GMEM_MOVEABLE: u32 = 0x0002;
    const CF_UNICODETEXT: u32 = 13;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd_new_owner: *mut std::ffi::c_void) -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, h_mem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        fn CloseClipboard() -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut std::ffi::c_void;
        fn GlobalLock(h_mem: *mut std::ffi::c_void) -> *mut u16;
        fn GlobalUnlock(h_mem: *mut std::ffi::c_void) -> i32;
        fn GlobalFree(h_mem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    }

    let wide: Vec<u16> = OsStr::new(text).encode_wide().chain(Some(0)).collect();
    let byte_len = wide.len().saturating_mul(std::mem::size_of::<u16>());

    // SAFETY: Standard Win32 clipboard sequence allocating movable UTF-16 memory, transferring
    // ownership to Windows on successful `SetClipboardData`, and freeing only on error.
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return Err("OpenClipboard failed".into());
        }
        let h_mem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if h_mem.is_null() {
            let _ = CloseClipboard();
            return Err("GlobalAlloc failed".into());
        }
        let ptr = GlobalLock(h_mem);
        if ptr.is_null() {
            let _ = GlobalFree(h_mem);
            let _ = CloseClipboard();
            return Err("GlobalLock failed".into());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(h_mem);
        let _ = EmptyClipboard();
        let res = SetClipboardData(CF_UNICODETEXT, h_mem);
        let _ = CloseClipboard();
        if res.is_null() {
            let _ = GlobalFree(h_mem);
            return Err("SetClipboardData failed".into());
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn write_clipboard_macos(text: &str) -> Result<(), String> {
    let mut child = hidden_command("pbcopy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to launch pbcopy: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| format!("Failed writing to pbcopy: {e}"))?;
    }
    let status = child
        .wait()
        .map_err(|e| format!("Failed waiting on pbcopy: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("pbcopy exited with a non-zero status".into())
    }
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn write_clipboard_linux(text: &str) -> Result<(), String> {
    let candidates: [(&str, &[&str]); 3] = [
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];
    for (bin, args) in candidates {
        if let Ok(mut child) = hidden_command(bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            if let Ok(status) = child.wait()
                && status.success()
            {
                return Ok(());
            }
        }
    }
    Err("Clipboard utility not found (install wl-copy, xclip, or xsel).".into())
}

pub(crate) fn copy_to_clipboard_blocking(text: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        write_clipboard_win32(text)
    }
    #[cfg(target_os = "macos")]
    {
        write_clipboard_macos(text)
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        write_clipboard_linux(text)
    }
}

pub(crate) fn load_theme_is_dark() -> bool {
    let path = oxidite_data_dir().join("console-theme.txt");
    match std::fs::read_to_string(path) {
        Ok(raw) => !raw.trim().eq_ignore_ascii_case("light"),
        Err(_) => true,
    }
}

pub(crate) fn save_theme_is_dark(dark: bool) {
    let dir = oxidite_data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(
        dir.join("console-theme.txt"),
        if dark { "dark\n" } else { "light\n" },
    );
}

pub(crate) fn maybe_run_cli_setup() -> bool {
    let args: Vec<String> = std::env::args().collect();
    if !args.iter().any(|a| a == "--setup-prerequisites") {
        return false;
    }

    let report = check_prerequisites_blocking();
    let missing: Vec<_> = report.items.iter().filter(|i| !i.installed).collect();
    if missing.is_empty() {
        println!("All Oxidite prerequisites (Tailscale, Edge WebView2) are already installed.");
        return true;
    }

    println!("Missing Oxidite prerequisites:");
    for item in &missing {
        println!("  - {} ({})", item.name, item.install_command);
    }
    if !report.installer_available {
        println!("Automatic installation is not available on this system; use the command above.");
        return true;
    }
    let method = missing
        .iter()
        .find_map(|i| i.install_method.clone())
        .unwrap_or_default();
    print!("Install missing prerequisites via {method} now? [y/N]: ");
    let _ = std::io::stdout().flush();

    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        let ids: Vec<String> = missing.iter().map(|i| i.id.clone()).collect();
        let res = install_prerequisites_blocking(&ids);
        println!("{}\n{}", res.message, res.output);
    } else {
        println!("Skipped prerequisite installation.");
    }
    true
}

#[cfg(windows)]
pub(crate) struct SingleInstanceGuard(*mut std::ffi::c_void);

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
            }
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Ensures only one Oxidite Console window runs per Windows user session.
/// If another instance is already open, restores and focuses its window cleanly and returns `None`.
#[cfg(windows)]
pub(crate) fn acquire_single_instance_or_focus() -> Option<SingleInstanceGuard> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};

    const ERROR_ALREADY_EXISTS: u32 = 183;
    const SW_RESTORE: i32 = 9;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(
            lp_mutex_attributes: *mut std::ffi::c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> *mut std::ffi::c_void;
        fn GetLastError() -> u32;
        fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn FindWindowW(
            lp_class_name: *const u16,
            lp_window_name: *const u16,
        ) -> *mut std::ffi::c_void;
        fn ShowWindow(hwnd: *mut std::ffi::c_void, n_cmd_show: i32) -> i32;
        fn BringWindowToTop(hwnd: *mut std::ffi::c_void) -> i32;
        fn SetForegroundWindow(hwnd: *mut std::ffi::c_void) -> i32;
    }

    let mutex_name: Vec<u16> = OsStr::new("Local\\OxiditeConsoleSingleInstance")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let handle = unsafe { CreateMutexW(null_mut(), 0, mutex_name.as_ptr()) };
    if handle.is_null() {
        return Some(SingleInstanceGuard(null_mut()));
    }
    let last_err = unsafe { GetLastError() };
    if last_err == ERROR_ALREADY_EXISTS {
        let title: Vec<u16> = OsStr::new("Oxidite Console")
            .encode_wide()
            .chain(Some(0))
            .collect();
        unsafe {
            let hwnd = FindWindowW(null(), title.as_ptr());
            if !hwnd.is_null() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = BringWindowToTop(hwnd);
                let _ = SetForegroundWindow(hwnd);
            }
            let _ = CloseHandle(handle);
        }
        return None;
    }
    Some(SingleInstanceGuard(handle))
}

#[cfg(test)]
mod tests {
    #[test]
    fn systemd_missing_unit_is_not_an_error() {
        assert!(is_systemd_not_found("not-found\n", ""));
        assert!(is_systemd_not_found(
            "",
            "Failed to get unit file state for x.service: No such file or directory"
        ));
        assert!(!is_systemd_not_found(
            "",
            "Failed to connect to bus: No medium found"
        ));
    }

    #[test]
    fn systemd_unit_has_required_sections_and_quotes_exec_path() {
        let unit = render_systemd_unit(
            std::path::Path::new("/opt/my apps/oxidited%x"),
            "127.0.0.1",
            3030,
        );
        assert!(
            unit.contains("[Unit]") && unit.contains("[Service]") && unit.contains("[Install]")
        );
        assert!(unit.contains("WantedBy=default.target"));
        assert!(unit.contains("Environment=OXIDITE_HOST=127.0.0.1"));
        assert!(unit.contains("Environment=OXIDITE_PORT=3030"));
        assert!(
            unit.contains("ExecStart=\"/opt/my apps/oxidited%%x\""),
            "path with spaces and % must be quoted/escaped: {unit}"
        );
    }

    #[test]
    fn launchd_plist_escapes_xml_and_declares_agent_keys() {
        let plist = render_launchd_plist(
            "dev.akashmansingh.oxidited",
            std::path::Path::new("/Users/a&b/<bin>/oxidited"),
            "0.0.0.0",
            3030,
        );
        assert!(plist.starts_with("<?xml"));
        assert!(plist.contains("<key>Label</key><string>dev.akashmansingh.oxidited</string>"));
        assert!(plist.contains("<string>/Users/a&amp;b/&lt;bin&gt;/oxidited</string>"));
        assert!(plist.contains("<key>RunAtLoad</key><true/>"));
        assert!(plist.contains("<key>OXIDITE_PORT</key><string>3030</string>"));
        assert!(
            !plist.contains("a&b"),
            "raw ampersand would make the plist invalid"
        );
        assert!(plist.trim_end().ends_with("</plist>"));
    }

    use super::*;

    #[test]
    fn gateway_url_never_uses_tauri_localhost() {
        assert!(!gateway_base_url().contains("tauri.localhost"));
    }

    #[test]
    fn parses_reg_pv_and_schtasks_status_cleanly() {
        let reg_out =
            "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\...\r\n    pv    REG_SZ    131.0.2903.86\r\n";
        assert_eq!(
            parse_reg_pv_value(reg_out).as_deref(),
            Some("131.0.2903.86")
        );
        assert_eq!(parse_reg_pv_value("    pv    REG_SZ    0.0.0.0\r\n"), None);

        assert_eq!(
            parse_schtasks_status("TaskName: \\OxiditeGateway\nStatus:   Disabled\n"),
            "Disabled"
        );
        assert_eq!(
            parse_schtasks_status("Scheduled Task State: Ready\n"),
            "Ready"
        );
    }

    #[test]
    fn generates_distinct_256bit_csprng_gateway_tokens() {
        let a = generate_csprng_gateway_token().expect("csprng ok");
        let b = generate_csprng_gateway_token().expect("csprng ok");
        assert!(a.starts_with("oxg_"));
        assert_eq!(a.len(), 68);
        assert_ne!(a, b);
    }

    #[test]
    fn masks_token_preserving_prefix_and_extracts_tailscale_login_url() {
        let masked = mask_token("oxg_0123456789abcdef");
        assert!(masked.starts_with("oxg_"));
        assert!(!masked.contains("012345"));
        assert_eq!(mask_token(""), "");

        let url = extract_tailscale_login_url(
            "To authenticate, visit:\n\n\thttps://login.tailscale.com/a/1234567890.\n",
        );
        assert_eq!(
            url.as_deref(),
            Some("https://login.tailscale.com/a/1234567890")
        );
    }
}
