#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api_client;
mod backend;
mod qr;
mod theme;
mod ui;

use eframe::egui;
use std::sync::Arc;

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

    let console_state = Arc::new(backend::ConsoleRuntimeState::new());

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1140.0, 740.0])
            .with_min_inner_size([780.0, 540.0])
            .with_title("Oxidite Console")
            .with_icon(Arc::new(load_app_icon())),
        ..Default::default()
    };

    eframe::run_native(
        "Oxidite Console",
        native_options,
        Box::new(move |cc| Ok(Box::new(ui::ConsoleApp::new(cc, console_state)))),
    )
}
