//! Linux desktop integration: ensures Wayland/X11 docks display the Oxidite logo.

#[cfg(target_os = "linux")]
mod imp {
    use std::fs;
    use std::io::Write;
    use std::path::{Path, PathBuf};

    /// Wayland `app_id` / X11 `WM_CLASS`. Matches `oxidite.desktop` and `StartupWMClass`.
    pub(crate) const APP_ID: &str = "oxidite";
    const ICON_NAME: &str = "oxidite";

    const ICON_SVG: &[u8] = include_bytes!("../icons/icon.svg");
    const ICON_192: &[u8] = include_bytes!("../icons/icon-192.png");
    const ICON_512: &[u8] = include_bytes!("../icons/icon-512.png");

    fn exec_quote(path: &Path) -> Option<String> {
        let text = path.to_str()?;
        if text.chars().any(char::is_control) {
            return None;
        }
        let mut out = String::from("\"");
        for c in text.chars() {
            match c {
                '"' | '`' | '$' => {
                    out.push_str("\\\\");
                    out.push(c);
                }
                '\\' => out.push_str("\\\\\\\\"),
                '%' => out.push_str("%%"),
                _ => out.push(c),
            }
        }
        out.push('"');
        Some(out)
    }

    fn desktop_file_contents(exe: &Path) -> Option<String> {
        let exec = exec_quote(exe)?;
        Some(format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=Oxidite\n\
             Comment=Oxidite\n\
             Exec={exec}\n\
             Icon={ICON_NAME}\n\
             Terminal=false\n\
             X-TerminalArgExec=-e\n\
             X-TerminalArgDir=--cwd\n\
             Categories=Development;System;TerminalEmulator;\n\
             StartupNotify=true\n\
             StartupWMClass={APP_ID}\n"
        ))
    }

    fn data_home() -> Option<PathBuf> {
        match std::env::var_os("XDG_DATA_HOME") {
            Some(v) if !v.is_empty() && Path::new(&v).is_absolute() => Some(PathBuf::from(v)),
            _ => std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(|h| PathBuf::from(h).join(".local/share")),
        }
    }

    fn write_if_changed(path: &Path, bytes: &[u8]) -> std::io::Result<bool> {
        if fs::read(path).map(|old| old == bytes).unwrap_or(false) {
            return Ok(false);
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_file_name(format!(
            ".{}.{}.tmp",
            path.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("oxidite"),
            std::process::id()
        ));
        {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(bytes)?;
        }
        if let Err(e) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(true)
    }

    pub(crate) fn ensure_desktop_entry() {
        if Path::new("/usr/share/applications")
            .join(format!("{APP_ID}.desktop"))
            .is_file()
        {
            return;
        }
        let (Some(data_home), Ok(exe)) = (data_home(), std::env::current_exe()) else {
            return;
        };
        let Some(desktop) = desktop_file_contents(&exe) else {
            return;
        };
        for (rel, bytes) in [
            ("icons/hicolor/scalable/apps/oxidite.svg", ICON_SVG),
            ("icons/hicolor/192x192/apps/oxidite.png", ICON_192),
            ("icons/hicolor/512x512/apps/oxidite.png", ICON_512),
        ] {
            let _ = write_if_changed(&data_home.join(rel), bytes);
        }
        let _ = write_if_changed(
            &data_home.join(format!("applications/{APP_ID}.desktop")),
            desktop.as_bytes(),
        );
    }
}

#[cfg(target_os = "linux")]
pub(crate) use imp::{APP_ID, ensure_desktop_entry};

#[cfg(not(target_os = "linux"))]
pub(crate) const APP_ID: &str = "oxidite";
