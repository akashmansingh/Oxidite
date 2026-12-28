//! "Launch on sign-in", read from and written to the operating system's own startup list.
//! Every function here touches the disk or runs a program, so call them off the UI thread.

#[cfg(unix)]
use std::path::PathBuf;

#[cfg(all(unix, not(target_os = "macos")))]
fn entry_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("autostart").join("oxidite.desktop"))
}

#[cfg(target_os = "macos")]
fn entry_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/LaunchAgents/com.oxidite.app.plist"))
}

/// A desktop entry `Exec` value: quoted, with the characters the format reserves escaped.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn desktop_entry(exe: &str) -> String {
    let mut quoted = String::new();
    for c in exe.chars().filter(|c| !c.is_control()) {
        match c {
            '"' | '`' | '$' => quoted.extend(['\\', '\\', c]),
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    format!("[Desktop Entry]\nType=Application\nName=Oxidite\nExec=\"{quoted}\"\nTerminal=false\n")
}

#[cfg(any(target_os = "macos", test))]
fn launch_agent(exe: &str) -> String {
    let exe = exe
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\"><dict>\n\
<key>Label</key><string>com.oxidite.app</string>\n\
<key>ProgramArguments</key><array><string>{exe}</string></array>\n\
<key>RunAtLoad</key><true/>\n\
</dict></plist>\n"
    )
}

#[cfg(unix)]
#[must_use]
pub fn is_enabled() -> bool {
    entry_path().is_some_and(|p| p.is_file())
}

#[cfg(unix)]
pub fn set_enabled(on: bool) -> Result<(), String> {
    let path = entry_path().ok_or("No home folder")?;
    if !on {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_str().ok_or("Program path is not valid text")?;
    #[cfg(target_os = "macos")]
    let text = launch_agent(exe);
    #[cfg(not(target_os = "macos"))]
    let text = desktop_entry(exe);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, text).map_err(|e| e.to_string())
}

#[cfg(windows)]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

#[cfg(windows)]
fn reg(args: &[&str]) -> Result<bool, String> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("reg.exe")
        .args(args)
        .creation_flags(0x0800_0000)
        .output()
        .map(|o| o.status.success())
        .map_err(|e| e.to_string())
}

#[cfg(windows)]
#[must_use]
pub fn is_enabled() -> bool {
    reg(&["query", RUN_KEY, "/v", "Oxidite"]).unwrap_or(false)
}

#[cfg(windows)]
pub fn set_enabled(on: bool) -> Result<(), String> {
    let ok = if on {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let command = format!("\"{}\"", exe.display());
        reg(&[
            "add", RUN_KEY, "/v", "Oxidite", "/t", "REG_SZ", "/d", &command, "/f",
        ])?
    } else {
        !is_enabled() || reg(&["delete", RUN_KEY, "/v", "Oxidite", "/f"])?
    };
    if ok {
        Ok(())
    } else {
        Err("Windows refused the change".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_paths_are_escaped() {
        assert!(desktop_entry("/a b/100%").contains("Exec=\"/a b/100%%\""));
        assert!(desktop_entry("/x\n\"y").contains("Exec=\"/x\\\\\"y\""));
        assert!(launch_agent("/A&B").contains("<string>/A&amp;B</string>"));
    }
}
