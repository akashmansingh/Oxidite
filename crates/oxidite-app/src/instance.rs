//! Handing a new launch to a window that is already open.
//!
//! The window listens on a loopback port and writes the port and a random key to a file
//! only the user can read. A launch that wants to attach sends its request there.

use crate::gateway;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

const FILE: &str = "instance";
const MAX_REQUEST: usize = 64 * 1024;
const PATIENCE: Duration = Duration::from_secs(1);

/// What a new launch asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub cwd: Option<PathBuf>,
    /// The words after `-e`; empty opens a plain tab.
    pub command: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    key: String,
    request: Request,
}

/// The command as one shell line that replaces the shell, or `None` if it cannot be typed.
#[must_use]
pub fn shell_line(command: &[String]) -> Option<String> {
    if command.is_empty() || command.iter().any(|w| w.chars().any(char::is_control)) {
        return None;
    }
    let mut line = String::from("exec");
    for word in command {
        line.push_str(" '");
        line.push_str(&word.replace('\'', "'\\''"));
        line.push('\'');
    }
    Some(line)
}

/// Sends `request` to the open window. False means there is none to take it.
pub fn hand_over(request: &Request) -> bool {
    hand_over_in(&gateway::oxidite_data_dir(), request)
}

fn hand_over_in(dir: &Path, request: &Request) -> bool {
    let file_path = dir.join(FILE);
    let saved = match std::fs::read_to_string(&file_path) {
        Ok(s) => s,
        Err(_) => return false,
    };
    let Some((port_str, key)) = saved.trim().split_once(' ') else {
        return false;
    };
    let Ok(port) = port_str.parse::<u16>() else {
        return false;
    };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = match TcpStream::connect_timeout(&address, PATIENCE) {
        Ok(s) => s,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::ConnectionRefused
                && std::fs::read_to_string(&file_path).is_ok_and(|cur| cur == saved)
            {
                let _ = std::fs::remove_file(&file_path);
            }
            return false;
        }
    };
    let mut send = || -> Option<()> {
        stream.set_read_timeout(Some(PATIENCE)).ok()?;
        stream.set_write_timeout(Some(PATIENCE)).ok()?;
        let mut line = serde_json::to_string(&Envelope {
            key: key.to_string(),
            request: request.clone(),
        })
        .ok()?;
        line.push('\n');
        stream.write_all(line.as_bytes()).ok()?;
        let mut answer = [0u8; 2];
        stream.read_exact(&mut answer).ok()?;
        (answer == *b"ok").then_some(())
    };
    send().is_some()
}

pub struct Listener {
    pub requests: Receiver<Request>,
    file: PathBuf,
    line: String,
    port: u16,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Listener {
    /// `woken` runs after each request, so an idle window notices it.
    #[must_use]
    pub fn start(woken: impl Fn() + Send + 'static) -> Option<Self> {
        Self::start_in(&gateway::oxidite_data_dir(), woken)
    }

    fn start_in(dir: &Path, woken: impl Fn() + Send + 'static) -> Option<Self> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
        let port = socket.local_addr().ok()?.port();
        let key = gateway::generate_gateway_token().ok()?;
        let line = format!("{port} {key}");
        let (queue, requests) = sync_channel(8);
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stop_flag = std::sync::Arc::clone(&stop);
        std::thread::Builder::new()
            .name("instance-listener".to_string())
            .spawn(move || {
                for stream in socket.incoming() {
                    if stop_flag.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(mut stream) = stream else { continue };
                    let Some(request) = read_request(&mut stream, &key) else {
                        continue;
                    };
                    if queue.try_send(request).is_ok() {
                        let _ = stream.write_all(b"ok");
                        woken();
                    }
                }
            })
            .ok()?;
        std::fs::create_dir_all(dir).ok()?;
        let listener = Self {
            requests,
            file: dir.join(FILE),
            line,
            port,
            stop,
        };
        listener.claim();
        Some(listener)
    }

    /// Makes this window the one new launches go to.
    pub fn claim(&self) {
        use std::io::Write;
        let fresh = self
            .file
            .with_extension(format!("new.{}", uuid::Uuid::new_v4()));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        if let Ok(mut file) = opts.open(&fresh) {
            gateway::restrict_token_permissions(&fresh);
            if file.write_all(self.line.as_bytes()).is_ok() {
                drop(file);
                if std::fs::rename(&fresh, &self.file).is_err() {
                    let _ = std::fs::remove_file(&fresh);
                }
                return;
            }
            let _ = std::fs::remove_file(&fresh);
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = TcpStream::connect_timeout(
            &SocketAddr::from((Ipv4Addr::LOCALHOST, self.port)),
            Duration::from_millis(50),
        );
        if std::fs::read_to_string(&self.file).is_ok_and(|saved| saved == self.line) {
            let _ = std::fs::remove_file(&self.file);
        }
    }
}

fn read_request(stream: &mut TcpStream, key: &str) -> Option<Request> {
    let deadline = Instant::now() + PATIENCE;
    stream.set_read_timeout(Some(PATIENCE)).ok()?;
    let mut received = Vec::new();
    let mut chunk = [0u8; 4096];
    while !received.ends_with(b"\n") {
        let count = stream.read(&mut chunk).ok()?;
        if count == 0 || received.len() + count > MAX_REQUEST || Instant::now() > deadline {
            return None;
        }
        received.extend_from_slice(&chunk[..count]);
    }
    let envelope: Envelope = serde_json::from_slice(&received).ok()?;
    (envelope.key == key).then_some(envelope.request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_reaches_the_listener_only_with_its_key() {
        let dir = std::env::temp_dir().join(format!("oxidite-instance-{}", uuid::Uuid::new_v4()));
        let listener = Listener::start_in(&dir, || {}).expect("listener");
        let request = Request {
            cwd: Some(PathBuf::from("/tmp")),
            command: vec!["ls".into()],
        };
        assert!(hand_over_in(&dir, &request));
        assert_eq!(
            listener.requests.recv_timeout(PATIENCE),
            Ok(request.clone())
        );

        let saved = std::fs::read_to_string(dir.join(FILE)).expect("file");
        let port = saved.split_once(' ').expect("port").0;
        std::fs::write(dir.join(FILE), format!("{port} wrong")).expect("write");
        assert!(!hand_over_in(&dir, &request));
        assert!(listener.requests.try_recv().is_err());

        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn command_words_are_quoted() {
        let words = [
            "sh".to_string(),
            "-c".to_string(),
            "echo 'a b'; ls".to_string(),
        ];
        assert_eq!(
            shell_line(&words).as_deref(),
            Some("exec 'sh' '-c' 'echo '\\''a b'\\''; ls'")
        );
        assert_eq!(shell_line(&["a\nb".to_string()]), None);
    }
}
