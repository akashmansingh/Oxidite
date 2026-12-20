//! Linux desktop integration: makes the dock / taskbar show the Oxidite logo.
//!
//! GNOME, KDE and most other shells ignore the pixel icon a toolkit attaches to a window (Wayland
//! has no protocol for it at all). They look the window's `app_id` up in an installed
//! `<app_id>.desktop` file and use that file's `Icon=`. Packaged installs (`.deb`) ship that file;
//! the portable tarball, `cargo run` and AppImage-style launches do not, which leaves a generic
//! icon in the dock. [`ensure_desktop_entry`] registers a per-user entry on first start.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Wayland `app_id` / X11 `WM_CLASS`. Must equal the `.desktop` file stem and `StartupWMClass`.
pub(crate) const APP_ID: &str = "oxidite-console";
const ICON_NAME: &str = "oxidite";

const ICON_SVG: &[u8] = include_bytes!("../icons/icon.svg");
const ICON_192: &[u8] = include_bytes!("../icons/icon-192.png");
const ICON_512: &[u8] = include_bytes!("../icons/icon-512.png");

/// Quotes a path for the `Exec=` key (Desktop Entry spec: double-quote, escape `"` `` ` `` `$` `\`,
/// and double `%` so it is not read as a field code). Returns `None` for control characters.
fn exec_quote(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    if text.chars().any(|c| c.is_control()) {
        return None;
    }
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '`' | '$' => {
                // Exec-layer escape (`\c`), itself escaped for the key-value layer (`\\c`).
                out.push_str("\\\\");
                out.push(c);
            }
            // A literal backslash needs four: two layers of backslash-escaping.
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
         Name=Oxidite Console\n\
         Comment=Oxidite Terminal Session Gateway Control Panel\n\
         Exec={exec}\n\
         Icon={ICON_NAME}\n\
         Terminal=false\n\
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

/// Writes `path` only when its content differs, via a temp file + rename so a desktop shell never
/// reads a half-written file.
fn write_if_changed(path: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    if fs::read(path).map(|old| old == bytes).unwrap_or(false) {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp-oxidite");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
    }
    fs::rename(&tmp, path)?;
    Ok(true)
}

fn install_entry(data_home: &Path, exe: &Path) -> std::io::Result<bool> {
    let Some(desktop) = desktop_file_contents(exe) else {
        return Ok(false);
    };
    let mut changed = false;
    for (rel, bytes) in [
        ("icons/hicolor/scalable/apps/oxidite.svg", ICON_SVG),
        ("icons/hicolor/192x192/apps/oxidite.png", ICON_192),
        ("icons/hicolor/512x512/apps/oxidite.png", ICON_512),
    ] {
        changed |= write_if_changed(&data_home.join(rel), bytes)?;
    }
    changed |= write_if_changed(
        &data_home.join(format!("applications/{APP_ID}.desktop")),
        desktop.as_bytes(),
    )?;
    Ok(changed)
}

/// Best-effort and silent: the console must start even on a read-only or non-standard `$HOME`.
pub(crate) fn ensure_desktop_entry() {
    // A packaged install already provides the entry and icons system-wide.
    if Path::new("/usr/share/applications")
        .join(format!("{APP_ID}.desktop"))
        .is_file()
    {
        return;
    }
    let (Some(data_home), Ok(exe)) = (data_home(), std::env::current_exe()) else {
        return;
    };
    // Shells watch these directories, so no icon-cache refresh is needed (and a hand-made user
    // cache could shadow icons other apps add later).
    let _ = install_entry(&data_home, &exe);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("oxidite_desktop_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn exec_line_quotes_paths_with_spaces_and_special_characters() {
        assert_eq!(
            exec_quote(Path::new("/opt/Oxidite Console/oxidite-console")).unwrap(),
            "\"/opt/Oxidite Console/oxidite-console\""
        );
        assert_eq!(
            exec_quote(Path::new("/tmp/a$b`c\"d%e")).unwrap(),
            "\"/tmp/a\\\\$b\\\\`c\\\\\"d%%e\""
        );
        assert_eq!(
            exec_quote(Path::new("/tmp/a\\b")).unwrap(),
            "\"/tmp/a\\\\\\\\b\""
        );
        assert!(exec_quote(Path::new("/tmp/a\nb")).is_none());
    }

    #[test]
    fn desktop_entry_matches_window_app_id_and_icon() {
        let text = desktop_file_contents(Path::new("/usr/local/bin/oxidite-console")).unwrap();
        assert!(text.contains(&format!("StartupWMClass={APP_ID}\n")));
        assert!(text.contains("Icon=oxidite\n"));
        assert!(text.contains("Exec=\"/usr/local/bin/oxidite-console\"\n"));
    }

    #[test]
    fn install_writes_entry_and_icons_once_and_is_idempotent() {
        let home = temp_dir("install");
        let exe = Path::new("/home/u/oxidite-console");
        assert!(install_entry(&home, exe).unwrap());
        assert!(home.join("applications/oxidite-console.desktop").is_file());
        for rel in [
            "icons/hicolor/scalable/apps/oxidite.svg",
            "icons/hicolor/192x192/apps/oxidite.png",
            "icons/hicolor/512x512/apps/oxidite.png",
        ] {
            assert!(!fs::read(home.join(rel)).unwrap().is_empty(), "{rel}");
        }
        assert!(
            !install_entry(&home, exe).unwrap(),
            "second run must be a no-op"
        );
        // A moved binary rewrites only the desktop file.
        assert!(install_entry(&home, Path::new("/opt/oxidite-console")).unwrap());
        let _ = fs::remove_dir_all(&home);
    }
}
