#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod blocks;
mod composer;
mod core_state;
mod default_terminal;
mod design_system;
mod dialogs;
mod diff_pane;
mod file_editor;
mod gateway;
mod git_dock;
mod github_panel;
mod grid_snap;
mod host_control;
mod hotkey;
mod i18n;
mod i18n_table;
mod icon_render;
mod icons;
mod input;
mod instance;
mod interaction;
mod keybinding_editor;
mod keymap;
mod layout;
mod links;
mod linux_desktop;
mod markdown;
mod notify;
mod overlays;
mod palette;
mod project_banner;
mod rich_copy;
mod settings_ui;
mod settings_view;
mod shell_quote;
mod smart_tabs;
mod split_tree;
mod ssh_modal;
mod startup;
mod tailscale_install;
mod terminal_view;
mod theme_picker;
mod theme_sync;
mod top_ribbon;
mod tray;
mod visual_verify;
mod web_themes;
mod window_fx;
mod winscp;

use eframe::egui;
use std::sync::Arc;

fn load_app_icon() -> egui::IconData {
    // Pre-rendered 64x64 RGBA icon derived from `icons/icon.svg` (active-shell branding).
    let rgba = include_bytes!("../icons/icon-64.rgba").to_vec();
    egui::IconData {
        rgba,
        width: 64,
        height: 64,
    }
}

/// The folder passed by a file manager's "Open in Oxidite" entry.
fn folder_argument(raw: &std::ffi::OsStr) -> Option<std::path::PathBuf> {
    let text = raw.to_str()?.trim();
    if text.is_empty() {
        return None;
    }
    // Explorer passes a drive root as `"C:\"`, which Windows parses into `C:"`.
    let text = text
        .strip_suffix('"')
        .map_or_else(|| text.to_string(), |root| format!("{root}\\"));
    let dir = std::path::absolute(text).ok()?;
    dir.is_dir().then_some(dir)
}

fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1);
    let mut open_dir = None;
    let mut command = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--cwd" {
            open_dir = args.next().and_then(|raw| folder_argument(&raw));
        } else if let Some(raw) = arg.to_str().and_then(|a| a.strip_prefix("--cwd=")) {
            open_dir = folder_argument(raw.as_ref());
        } else if cfg!(unix) && arg == "-e" {
            // Everything after `-e` is the program to run and its arguments.
            command = args
                .by_ref()
                .map(|w| w.to_string_lossy().into_owned())
                .collect();
        } else if arg == "--dump-visual-snapshots" {
            let dir = args
                .next()
                .unwrap_or_else(|| "e2e-out/desktop-visual".into());
            match visual_verify::generate_all_snapshots(std::path::Path::new(&dir)) {
                Ok(files) => {
                    for path in files {
                        println!("{}", path.display());
                    }
                    return Ok(());
                }
                Err(err) => {
                    eprintln!("visual snapshot generation failed: {err}");
                    std::process::exit(1);
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    if !gateway::is_portable() {
        linux_desktop::ensure_desktop_entry();
    }

    // A window can only be made see-through when it is created.
    let prefs = theme_sync::DesktopPrefs::load_from_disk();
    i18n::set(&prefs.language);
    // A program runs where it was started from, unless told otherwise.
    if !command.is_empty() && open_dir.is_none() {
        open_dir = std::env::current_dir().ok();
    }
    let request = instance::Request {
        cwd: open_dir.clone(),
        command,
    };
    if prefs.new_instance == "attach" && instance::hand_over(&request) {
        return Ok(());
    }
    let command = request.command;
    let see_through = prefs.wants_transparency(window_fx::SUPPORTED);
    let mut viewport = egui::ViewportBuilder::default()
        .with_maximized(prefs.launch_mode == "maximized")
        .with_fullscreen(prefs.launch_mode == "fullscreen");
    if let Some(position) = prefs.launch_point() {
        viewport = viewport.with_position(position);
    }
    let native_options = eframe::NativeOptions {
        viewport: viewport
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([720.0, 460.0])
            .with_title("Oxidite")
            .with_app_id(linux_desktop::APP_ID)
            .with_decorations(false)
            .with_transparent(see_through)
            .with_icon(Arc::new(load_app_icon())),
        ..Default::default()
    };

    eframe::run_native(
        "Oxidite",
        native_options,
        Box::new(|cc| Ok(Box::new(app::OxiditeApp::new(cc, open_dir, command)))),
    )
}
