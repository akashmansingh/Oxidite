//! "Open in WinSCP" for SSH panes. Only the user, host and port are handed over; WinSCP asks
//! for the password or key itself.

use crate::host_control::hidden_command;
use crate::layout::SshTarget;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::OnceLock;

/// The installed WinSCP, looked up once. Always `None` off Windows.
pub fn installed() -> Option<&'static PathBuf> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            if !cfg!(windows) {
                return None;
            }
            [
                ("ProgramFiles(x86)", "WinSCP"),
                ("ProgramFiles", "WinSCP"),
                ("LOCALAPPDATA", "Programs\\WinSCP"),
            ]
            .iter()
            .filter_map(|(var, dir)| {
                std::env::var_os(var).map(|root| PathBuf::from(root).join(dir).join("WinSCP.exe"))
            })
            .find(|path| path.is_absolute() && path.is_file())
        })
        .as_ref()
}

/// The `sftp://` address for a target, or `None` if the host is not a plain name or address.
/// The user name is percent-encoded, so it cannot add WinSCP session parameters.
pub fn session_url(target: &SshTarget) -> Option<String> {
    let host = target.host.as_str();
    let ipv6 = host.contains(':');
    let plain = |c: char| {
        if ipv6 {
            c.is_ascii_hexdigit() || matches!(c, ':' | '.')
        } else {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')
        }
    };
    if host.is_empty() || target.user.is_empty() || !host.chars().all(plain) {
        return None;
    }
    let mut user = String::new();
    for byte in target.user.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            user.push(char::from(byte));
        } else {
            let _ = write!(user, "%{byte:02X}");
        }
    }
    let host = if ipv6 {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    Some(format!("sftp://{user}@{host}:{}/", target.port))
}

pub fn open(target: &SshTarget) -> Result<(), String> {
    let exe = installed().ok_or("WinSCP is not installed")?;
    let url = session_url(target).ok_or("This host name cannot be passed to WinSCP")?;
    // Same clean environment as other helper programs, so no gateway secrets are inherited.
    hidden_command(exe.as_os_str())
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("Could not start WinSCP: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(user: &str, host: &str) -> Option<String> {
        session_url(&SshTarget {
            host: host.into(),
            port: 2222,
            user: user.into(),
        })
    }

    #[test]
    fn builds_an_address_that_cannot_smuggle_options() {
        assert_eq!(
            url("me", "box.local").as_deref(),
            Some("sftp://me@box.local:2222/")
        );
        assert_eq!(
            url("a;b@c", "fe80::1").as_deref(),
            Some("sftp://a%3Bb%40c@[fe80::1]:2222/")
        );
        assert_eq!(url("me", "box/..;x"), None);
        assert_eq!(url("me", "a b"), None);
        assert_eq!(url("", "box"), None);
    }
}
