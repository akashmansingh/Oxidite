//! Local gateway bootstrap and credential resolution for Oxidite.
//!
//! Reads `~/.oxidite/gateway.token` (creating a CSPRNG `oxg_...` token with owner-only
//! permissions if absent) and spawns sibling `oxidited` via `OXIDITE_TOKEN_FILE` without
//! exposing secrets in process environment variables.

use oxidite_client::{RestClient, TlsPolicy};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use url::Url;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;

const DEFAULT_GATEWAY_HOST: &str = "127.0.0.1";
const DEFAULT_GATEWAY_PORT: u16 = 3030;

#[derive(Debug, Clone)]
pub struct GatewayBootstrap {
    pub base_url: Url,
    pub token: String,
}

#[must_use]
pub fn oxidite_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("OXIDITE_DATA_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| portable_data_dir(exe.parent()?))
    {
        return dir;
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".oxidite")
}

/// Whether the app keeps its data beside the program.
#[cfg(target_os = "linux")]
#[must_use]
pub fn is_portable() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| portable_data_dir(exe.parent()?))
        .is_some()
}

/// A `portable` or `portable.txt` file beside the program keeps all data in its folder.
fn portable_data_dir(exe_dir: &Path) -> Option<PathBuf> {
    ["portable", "portable.txt"]
        .iter()
        .any(|marker| exe_dir.join(marker).is_file())
        .then(|| exe_dir.join("data"))
}

#[must_use]
pub fn gateway_token_file_path() -> PathBuf {
    if let Ok(p) = std::env::var("OXIDITE_TOKEN_FILE")
        && !p.trim().is_empty()
    {
        return PathBuf::from(p.trim());
    }
    oxidite_data_dir().join("gateway.token")
}

#[must_use]
pub fn gateway_host_port() -> (String, u16) {
    let host = std::env::var("OXIDITE_HOST")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_GATEWAY_HOST.to_string());
    let port = std::env::var("OXIDITE_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|p| *p > 0)
        .unwrap_or(DEFAULT_GATEWAY_PORT);
    (host, port)
}

#[must_use]
pub fn gateway_base_url() -> Url {
    let (host, port) = gateway_host_port();
    let connect = match host.trim() {
        "0.0.0.0" | "localhost" => "127.0.0.1",
        "::" => "::1",
        other => other,
    };
    let clean = connect.trim_matches(['[', ']']);
    let raw = if clean.contains(':') {
        format!("http://[{clean}]:{port}")
    } else {
        format!("http://{clean}:{port}")
    };
    Url::parse(&raw).expect("gateway loopback URL must parse")
}

fn read_persisted_gateway_token(path: &Path) -> Option<String> {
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
            Err(format!("BCryptGenRandom failed: 0x{status:08x}"))
        }
    }
    #[cfg(not(windows))]
    {
        use std::io::Read as _;
        let mut f = std::fs::File::open("/dev/urandom")
            .map_err(|e| format!("failed to open /dev/urandom: {e}"))?;
        f.read_exact(buf)
            .map_err(|e| format!("failed to read /dev/urandom: {e}"))
    }
}

pub(crate) fn generate_gateway_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    fill_os_random(&mut bytes)?;
    let mut out = String::with_capacity(68);
    out.push_str("oxg_");
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

pub(crate) fn restrict_token_permissions(path: &Path) {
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
            let mut cmd = Command::new("icacls.exe");
            cmd.args([
                path.to_string_lossy().as_ref(),
                "/inheritance:r",
                "/grant:r",
                &grant,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
            let _ = cmd.status();
        }
    }
}

pub fn is_loopback_base_url(base_url: &str) -> bool {
    Url::parse(base_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .is_some_and(|h| {
            let bare = h.trim_start_matches('[').trim_end_matches(']');
            bare.eq_ignore_ascii_case("localhost") || bare == "127.0.0.1" || bare == "::1"
        })
}

pub fn load_or_create_gateway_token() -> Result<String, String> {
    let path = gateway_token_file_path();
    if let Some(existing) = read_persisted_gateway_token(&path) {
        return Ok(existing);
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        let _ = builder.create(parent);
    }
    let token = generate_gateway_token()?;
    let mut nonce = [0u8; 8];
    let _ = fill_os_random(&mut nonce);
    let mut nonce_hex = String::with_capacity(16);
    for b in nonce {
        use std::fmt::Write as _;
        let _ = write!(&mut nonce_hex, "{b:02x}");
    }
    let tmp_path = path.with_file_name(format!(".gateway.{}.{nonce_hex}.tmp", std::process::id()));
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
    restrict_token_permissions(&tmp_path);
    match std::fs::hard_link(&tmp_path, &path) {
        Ok(()) => {
            let _ = std::fs::remove_file(&tmp_path);
            restrict_token_permissions(&path);
            Ok(token)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = std::fs::remove_file(&tmp_path);
            read_persisted_gateway_token(&path)
                .ok_or_else(|| "gateway token file exists but cannot be read".to_string())
        }
        Err(_) => {
            std::fs::rename(&tmp_path, &path).map_err(|e| {
                let _ = std::fs::remove_file(&tmp_path);
                format!("failed to persist token file: {e}")
            })?;
            restrict_token_permissions(&path);
            Ok(token)
        }
    }
}

#[must_use]
pub fn find_oxidited_binary() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("OXIDITE_GATEWAY_BIN") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let bin_name = if cfg!(windows) {
        "oxidited.exe"
    } else {
        "oxidited"
    };
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin_name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    #[cfg(windows)]
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let installed = PathBuf::from(local_app)
            .join("Oxidite")
            .join("bin")
            .join(bin_name);
        if installed.is_file() {
            return Some(installed);
        }
    }
    #[cfg(not(windows))]
    if let Ok(home) = std::env::var("HOME") {
        let installed = PathBuf::from(home).join(".local/bin").join(bin_name);
        if installed.is_file() {
            return Some(installed);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let cand = dir.join(bin_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// Ensures local `oxidited` is reachable and returns `(base_url, token, started_by_app)`.
pub async fn ensure_local_gateway() -> Result<GatewayBootstrap, String> {
    let base_url = gateway_base_url();
    let token = load_or_create_gateway_token()?;
    let rest = RestClient::new(base_url.as_str(), TlsPolicy::Plain, None)
        .map_err(|e| e.to_string())?
        .with_timeout(Duration::from_millis(900));

    if rest.health().await.is_ok() {
        return Ok(GatewayBootstrap { base_url, token });
    }

    let bin = find_oxidited_binary().ok_or_else(|| "oxidited binary not found".to_string())?;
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
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start {}: {e}", bin.display()))?;

    for _ in 0..30 {
        if rest.health().await.is_ok() {
            return Ok(GatewayBootstrap { base_url, token });
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("oxidited exited early with {status}"));
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    Err("Launched oxidited, but /health did not respond within 4.5s".to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_marker_file_turns_on_portable_mode() {
        let dir = std::env::temp_dir().join(format!("oxidite-portable-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(super::portable_data_dir(&dir), None);
        std::fs::write(dir.join("portable.txt"), "").unwrap();
        assert_eq!(super::portable_data_dir(&dir), Some(dir.join("data")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
