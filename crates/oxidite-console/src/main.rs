#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api_client;
mod backend;
#[cfg(target_os = "linux")]
mod linux_desktop;
mod qr;
mod tailscale_install;
mod theme;
mod ui;

use eframe::egui;
use std::sync::Arc;

#[cfg(target_os = "linux")]
use linux_desktop::APP_ID;
#[cfg(not(target_os = "linux"))]
const APP_ID: &str = "oxidite-console";

fn load_app_icon() -> egui::IconData {
    // Crisp 64x64 RGBA icon pre-rendered from `icons/icon.svg` (active-shell branding)
    let rgba = include_bytes!("../icons/icon-64.rgba").to_vec();
    egui::IconData {
        rgba,
        width: 64,
        height: 64,
    }
}

fn main() -> eframe::Result {
    if backend::maybe_run_cli_setup() {
        return Ok(());
    }

    #[cfg(windows)]
    let _single_instance = match backend::acquire_single_instance_or_focus() {
        Some(guard) => guard,
        None => return Ok(()),
    };

    // Register the logo with the desktop shell (dock/taskbar icon) before the window maps.
    #[cfg(target_os = "linux")]
    linux_desktop::ensure_desktop_entry();

    let console_state = Arc::new(backend::ConsoleRuntimeState::new());

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1140.0, 740.0])
            .with_min_inner_size([780.0, 540.0])
            .with_title("Oxidite Console")
            // Wayland app_id / X11 WM_CLASS: must match `oxidite-console.desktop` so the dock
            // shows the logo from that entry instead of a generic icon.
            .with_app_id(APP_ID)
            .with_icon(Arc::new(load_app_icon())),
        ..Default::default()
    };

    eframe::run_native(
        "Oxidite Console",
        native_options,
        Box::new(move |cc| Ok(Box::new(ui::ConsoleApp::new(cc, console_state)))),
    )
}
