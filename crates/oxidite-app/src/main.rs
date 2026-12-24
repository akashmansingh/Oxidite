#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod gateway;
mod input;
mod linux_desktop;
mod terminal_view;
mod theme_sync;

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

fn main() -> eframe::Result {
    #[cfg(target_os = "linux")]
    linux_desktop::ensure_desktop_entry();

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([640.0, 420.0])
            .with_title("Oxidite")
            .with_app_id(linux_desktop::APP_ID)
            .with_icon(Arc::new(load_app_icon())),
        ..Default::default()
    };

    eframe::run_native(
        "Oxidite",
        native_options,
        Box::new(|cc| Ok(Box::new(app::OxiditeApp::new(cc)))),
    )
}
