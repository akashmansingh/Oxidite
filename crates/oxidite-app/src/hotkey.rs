//! System-wide show/hide hotkey and quake mode (the window docked to a screen edge).

use eframe::egui::{self, Pos2, Vec2, ViewportCommand, WindowLevel};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Offered choices: (stored value, label). The empty value turns the hotkey off.
pub const HOTKEYS: [(&str, &str); 5] = [
    ("", "Off"),
    ("control+Backquote", "Ctrl+`"),
    ("alt+Backquote", "Alt+`"),
    ("control+alt+Space", "Ctrl+Alt+Space"),
    ("F12", "F12"),
];

pub const QUAKE_EDGES: [(&str, &str); 5] = [
    ("off", "Off"),
    ("top", "Top"),
    ("bottom", "Bottom"),
    ("left", "Left"),
    ("right", "Right"),
];

/// Where a docked window goes on a screen of `monitor` points; `None` when quake mode is off.
pub fn quake_rect(edge: &str, monitor: Vec2) -> Option<(Pos2, Vec2)> {
    let wide = Vec2::new(monitor.x, (monitor.y * 0.5).round());
    let tall = Vec2::new((monitor.x * 0.4).round(), monitor.y);
    match edge {
        "top" => Some((Pos2::ZERO, wide)),
        "bottom" => Some((Pos2::new(0.0, monitor.y - wide.y), wide)),
        "left" => Some((Pos2::ZERO, tall)),
        "right" => Some((Pos2::new(monitor.x - tall.x, 0.0), tall)),
        _ => None,
    }
}

#[derive(Default)]
pub struct WindowSummon {
    manager: Option<GlobalHotKeyManager>,
    registered: Option<HotKey>,
    chosen: String,
    pressed: Arc<AtomicBool>,
    /// Edge and screen size last applied; the size changes when the UI zoom does.
    docked: (String, Vec2),
}

impl WindowSummon {
    /// Call once a frame with the stored choices. Returns a message if the hotkey is refused.
    pub fn update(&mut self, ctx: &egui::Context, hotkey: &str, edge: &str) -> Option<String> {
        let error = self.register(ctx, hotkey);
        self.dock(ctx, edge);
        if self.pressed.swap(false, Ordering::Relaxed) {
            let (focused, minimized) = ctx.input(|i| {
                let view = i.viewport();
                (view.focused == Some(true), view.minimized == Some(true))
            });
            // Minimised rather than hidden: a hidden window stops drawing and cannot come back.
            if focused && !minimized {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
            } else {
                crate::tray::restore_main_window();
                ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
                self.docked = Default::default();
            }
            ctx.request_repaint();
        }
        error
    }

    fn register(&mut self, ctx: &egui::Context, choice: &str) -> Option<String> {
        if self.chosen == choice {
            return None;
        }
        self.chosen = choice.to_string();
        if let (Some(manager), Some(old)) = (&self.manager, self.registered.take()) {
            let _ = manager.unregister(old);
        }
        if choice.is_empty() {
            return None;
        }
        let failed = |e: &dyn std::fmt::Display| Some(format!("Global hotkey unavailable: {e}"));
        let hotkey: HotKey = match choice.parse() {
            Ok(hotkey) => hotkey,
            Err(e) => return failed(&e),
        };
        if self.manager.is_none() {
            let pressed = Arc::clone(&self.pressed);
            let wake = ctx.clone();
            GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
                if event.state == HotKeyState::Pressed {
                    pressed.store(true, Ordering::Relaxed);
                    wake.request_repaint();
                }
            }));
            match GlobalHotKeyManager::new() {
                Ok(manager) => self.manager = Some(manager),
                Err(e) => return failed(&e),
            }
        }
        match self.manager.as_ref()?.register(hotkey) {
            Ok(()) => {
                self.registered = Some(hotkey);
                None
            }
            Err(e) => failed(&e),
        }
    }

    fn dock(&mut self, ctx: &egui::Context, edge: &str) {
        let Some(monitor) = ctx.input(|i| i.viewport().monitor_size) else {
            return;
        };
        if self.docked.0 == edge && (edge == "off" || self.docked.1 == monitor) {
            return;
        }
        if let Some((position, size)) = quake_rect(edge, monitor) {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(position));
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::AlwaysOnTop));
        } else if quake_rect(&self.docked.0, monitor).is_some() {
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::Normal));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(1280.0, 800.0)));
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(40.0, 40.0)));
        }
        self.docked = (edge.to_string(), monitor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_offered_hotkey_parses() {
        for (value, _) in HOTKEYS.iter().skip(1) {
            assert!(value.parse::<HotKey>().is_ok(), "{value}");
        }
    }

    #[test]
    fn docks_against_the_chosen_edge() {
        let screen = Vec2::new(1000.0, 800.0);
        assert_eq!(quake_rect("off", screen), None);
        assert_eq!(
            quake_rect("bottom", screen),
            Some((Pos2::new(0.0, 400.0), Vec2::new(1000.0, 400.0)))
        );
        assert_eq!(
            quake_rect("right", screen),
            Some((Pos2::new(600.0, 0.0), Vec2::new(400.0, 800.0)))
        );
    }
}
