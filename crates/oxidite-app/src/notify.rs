//! Desktop notifications through each platform's own tool, sent from a dedicated thread so
//! the UI and async runtime never wait on them.

use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::{Duration, Instant};

const QUEUE: usize = 16;
const MAX_TEXT: usize = 120;
const CHILD_TIMEOUT: Duration = Duration::from_secs(10);

/// PowerShell reads the text from the environment, so it is never parsed as script.
#[cfg(any(windows, test))]
const WINDOWS_SCRIPT: &str = "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \
$n = New-Object System.Windows.Forms.NotifyIcon; \
$n.Icon = [System.Drawing.SystemIcons]::Information; $n.Visible = $true; \
$n.ShowBalloonTip(5000, $env:OXIDITE_NOTIFY_TITLE, $env:OXIDITE_NOTIFY_BODY, 'Info'); \
Start-Sleep -Seconds 5; $n.Dispose()";

/// Tab titles come from terminal output: strip controls, bound the length, and never let
/// the text look like a command-line option.
fn clean(text: &str) -> String {
    let flat: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect();
    let flat = flat.trim_start_matches(['-', ' ']);
    if flat.is_empty() {
        "Oxidite".to_string()
    } else {
        flat.to_string()
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn command(title: &str, body: &str) -> Command {
    // Notification daemons read the body as markup.
    let body = body
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let mut cmd = Command::new("notify-send");
    cmd.args(["--app-name=Oxidite", "--", title, &body]);
    cmd
}

#[cfg(target_os = "macos")]
fn command(title: &str, body: &str) -> Command {
    let mut cmd = Command::new("osascript");
    cmd.args([
        "-e",
        "on run argv",
        "-e",
        "display notification (item 2 of argv) with title (item 1 of argv)",
        "-e",
        "end run",
        title,
        body,
    ]);
    cmd
}

#[cfg(windows)]
fn command(title: &str, body: &str) -> Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", WINDOWS_SCRIPT])
        .env("OXIDITE_NOTIFY_TITLE", title)
        .env("OXIDITE_NOTIFY_BODY", body)
        .creation_flags(CREATE_NO_WINDOW);
    cmd
}

fn run(mut cmd: Command) {
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    // A missing notifier is not an error: the tab badge still shows.
    let Ok(mut child) = child else {
        return;
    };
    let started = Instant::now();
    while matches!(child.try_wait(), Ok(None)) {
        if started.elapsed() >= CHILD_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Queues a notification. It is dropped if the queue is full.
pub fn send(title: &str, body: &str) {
    static SENDER: OnceLock<Option<SyncSender<(String, String)>>> = OnceLock::new();
    let sender = SENDER.get_or_init(|| {
        let (tx, rx) = sync_channel::<(String, String)>(QUEUE);
        std::thread::Builder::new()
            .name("oxidite-notify".into())
            .spawn(move || {
                while let Ok((title, body)) = rx.recv() {
                    run(command(&title, &body));
                }
            })
            .ok()
            .map(|_| tx)
    });
    if let Some(tx) = sender {
        let _ = tx.try_send((clean(title), clean(body)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_from_terminals_is_bounded_and_harmless() {
        assert_eq!(clean("--help\x1b]0;x\x07"), "help]0;x");
        assert_eq!(clean("\n\n"), "Oxidite");
        assert_eq!(clean(&"a".repeat(500)).len(), MAX_TEXT);
    }

    #[test]
    fn text_is_passed_as_data_not_script() {
        let cmd = command("t'; rm -rf /", "<b>$(x)</b>");
        let script_args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
        if cfg!(windows) {
            assert!(script_args.iter().all(|a| !a.contains("rm -rf")));
        } else {
            assert!(script_args.iter().any(|a| a == "t'; rm -rf /"));
        }
        assert!(WINDOWS_SCRIPT.contains("$env:OXIDITE_NOTIFY_BODY"));
    }
}
