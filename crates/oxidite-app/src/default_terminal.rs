//! Making Oxidite the terminal that Linux desktops open.

#[cfg(target_os = "linux")]
pub const SUPPORTED: bool = true;
#[cfg(not(target_os = "linux"))]
pub const SUPPORTED: bool = false;

const ENTRY: &str = "oxidite.desktop";

/// `xdg-terminals.list` with Oxidite first, or without it. Other lines keep their order.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn with_entry(list: &str, on: bool) -> String {
    let mut lines: Vec<&str> = list.lines().filter(|l| l.trim() != ENTRY).collect();
    if on {
        let first = lines
            .iter()
            .position(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
            .unwrap_or(lines.len());
        lines.insert(first, ENTRY);
    }
    lines.iter().map(|l| format!("{l}\n")).collect()
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn first_choice(list: &str) -> Option<&str> {
    list.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{ENTRY, first_choice, with_entry};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    const GNOME: &str = "org.gnome.desktop.default-applications.terminal";

    fn list_path() -> Option<PathBuf> {
        let config = match std::env::var_os("XDG_CONFIG_HOME") {
            Some(v) if Path::new(&v).is_absolute() => PathBuf::from(v),
            _ => PathBuf::from(std::env::var_os("HOME")?).join(".config"),
        };
        Some(config.join("xdg-terminals.list"))
    }

    pub fn is_default() -> bool {
        list_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .is_some_and(|list| first_choice(&list) == Some(ENTRY))
    }

    fn gsettings(args: &[&str]) -> Option<String> {
        let out = Command::new("gsettings")
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn set_default(on: bool) -> Result<(), String> {
        let path = list_path().ok_or("no home folder")?;
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, with_entry(&old, on)).map_err(|e| e.to_string())?;
        // Older GNOME reads its own key instead. Absent elsewhere, which is fine.
        if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            if let Some(exe) = exe.to_str() {
                gsettings(&["set", GNOME, "exec", exe]);
                gsettings(&["set", GNOME, "exec-arg", "-e"]);
            }
        } else if gsettings(&["get", GNOME, "exec"]).is_some_and(|v| v.contains("oxidite")) {
            gsettings(&["reset", GNOME, "exec"]);
            gsettings(&["reset", GNOME, "exec-arg"]);
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub use imp::{is_default, set_default};

#[cfg(not(target_os = "linux"))]
pub fn is_default() -> bool {
    false
}

#[cfg(not(target_os = "linux"))]
pub fn set_default(_on: bool) -> Result<(), String> {
    Err("not available on this system".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oxidite_goes_first_and_leaves_the_rest() {
        let list = "# mine\nkitty.desktop\n";
        let on = with_entry(list, true);
        assert_eq!(on, "# mine\noxidite.desktop\nkitty.desktop\n");
        assert_eq!(first_choice(&on), Some(ENTRY));
        assert_eq!(with_entry(&on, false), list);
        assert_eq!(with_entry("", true), "oxidite.desktop\n");
    }
}
