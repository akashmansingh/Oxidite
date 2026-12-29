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

    fn config_dir() -> Option<PathBuf> {
        match std::env::var_os("XDG_CONFIG_HOME") {
            Some(v) if Path::new(&v).is_absolute() => Some(PathBuf::from(v)),
            _ => Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")),
        }
    }

    fn list_path() -> Option<PathBuf> {
        Some(config_dir()?.join("xdg-terminals.list"))
    }

    fn gnome_backup_path() -> Option<PathBuf> {
        Some(config_dir()?.join("oxidite-prev-gnome-terminal.txt"))
    }

    pub fn is_default() -> bool {
        if let Some(list) = list_path().and_then(|path| std::fs::read_to_string(path).ok()) {
            if let Some(choice) = first_choice(&list) {
                return choice == ENTRY;
            }
        }
        gsettings(&["get", GNOME, "exec"]).is_some_and(|v| v.contains("oxidite"))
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

    fn parse_gsettings_str(raw: &str) -> Option<String> {
        let t = raw.trim();
        let inner = t.strip_prefix('\'')?.strip_suffix('\'')?;
        Some(inner.replace("\\'", "'"))
    }

    pub fn set_default(on: bool) -> Result<(), String> {
        let path = list_path().ok_or("no home folder")?;
        let old = match std::fs::read_to_string(&path) {
            Ok(s) => Some(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("Cannot read {}: {e}", path.display())),
        };
        if on {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, with_entry(old.as_deref().unwrap_or(""), true))
                .map_err(|e| e.to_string())?;
        } else if let Some(prev) = old {
            std::fs::write(&path, with_entry(&prev, false)).map_err(|e| e.to_string())?;
        }
        // Older GNOME reads its own key instead. Preserve prior choice across on -> off toggle.
        if on {
            if let Some(backup) = gnome_backup_path()
                && let Some(prev_exec) =
                    gsettings(&["get", GNOME, "exec"]).and_then(|v| parse_gsettings_str(&v))
                && !prev_exec.to_ascii_lowercase().contains("oxidite")
            {
                let prev_arg = gsettings(&["get", GNOME, "exec-arg"])
                    .and_then(|v| parse_gsettings_str(&v))
                    .unwrap_or_default();
                let _ = std::fs::write(backup, format!("{prev_exec}\n{prev_arg}\n"));
            }
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            if let Some(exe) = exe.to_str() {
                gsettings(&["set", GNOME, "exec", exe]);
                gsettings(&["set", GNOME, "exec-arg", "-e"]);
            }
        } else if gsettings(&["get", GNOME, "exec"]).is_some_and(|v| v.contains("oxidite")) {
            let restored = gnome_backup_path()
                .and_then(|b| std::fs::read_to_string(b).ok())
                .and_then(|txt| {
                    let mut lines = txt.lines();
                    let ex = lines.next()?.trim().to_string();
                    let arg = lines.next().unwrap_or("").trim().to_string();
                    (!ex.is_empty()).then_some((ex, arg))
                });
            if let Some((prev_exec, prev_arg)) = restored {
                gsettings(&["set", GNOME, "exec", &prev_exec]);
                if prev_arg.is_empty() {
                    gsettings(&["reset", GNOME, "exec-arg"]);
                } else {
                    gsettings(&["set", GNOME, "exec-arg", &prev_arg]);
                }
                if let Some(backup) = gnome_backup_path() {
                    let _ = std::fs::remove_file(backup);
                }
            } else {
                gsettings(&["reset", GNOME, "exec"]);
                gsettings(&["reset", GNOME, "exec-arg"]);
            }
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
