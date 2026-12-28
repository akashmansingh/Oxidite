//! Per-tab settings, completion detection, and the tab context menu.

use crate::core_state::TabMeta;
use crate::web_themes::UiPalette;
use eframe::egui::{self, Color32, RichText};

/// Per-tab accent choices offered by the context menu.
pub const TAB_COLORS: [(&str, Color32); 7] = [
    ("Red", Color32::from_rgb(0xff, 0x54, 0x70)),
    ("Orange", Color32::from_rgb(0xff, 0x9f, 0x43)),
    ("Yellow", Color32::from_rgb(0xf2, 0xc1, 0x4e)),
    ("Green", Color32::from_rgb(0x34, 0xc4, 0x7c)),
    ("Teal", Color32::from_rgb(0x20, 0xd6, 0xc2)),
    ("Blue", Color32::from_rgb(0x5b, 0x8c, 0xff)),
    ("Purple", Color32::from_rgb(0xb6, 0x9c, 0xff)),
];

/// The color of a [`TAB_COLORS`] index, if it is one.
#[must_use]
pub fn accent(color: Option<usize>) -> Option<Color32> {
    color.and_then(|i| TAB_COLORS.get(i)).map(|c| c.1)
}

/// Notices when a pane's running command or program ends.
#[derive(Debug, Default)]
pub struct JobWatch {
    commands: u64,
    process: Option<String>,
    exited: bool,
    /// The shell reports commands itself (OSC 133), so process polling is not needed.
    integrated: bool,
}

impl JobWatch {
    /// Takes the current state as already seen, for history replayed on attach.
    pub fn rebase(&mut self, commands: u64, exited: bool) {
        self.commands = commands;
        self.exited = exited;
    }

    /// Returns what finished, if anything did since the last call.
    pub fn observe(&mut self, commands: u64, exited: bool) -> Option<String> {
        let command_done = commands > self.commands;
        let just_exited = exited && !self.exited;
        self.integrated |= command_done;
        self.commands = commands;
        self.exited = exited;
        if command_done {
            Some("Command".into())
        } else if just_exited {
            Some("Session".into())
        } else {
            None
        }
    }

    /// Takes one poll of the foreground process, for shells without OSC 133.
    pub fn observe_process(&mut self, process: Option<&str>) -> Option<String> {
        let previous = std::mem::replace(&mut self.process, process.map(str::to_owned));
        (process.is_none() && !self.integrated)
            .then_some(previous)
            .flatten()
    }

    #[must_use]
    pub fn process(&self) -> Option<&str> {
        self.process.as_deref()
    }
}

/// A choice made in the context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabCommand {
    Rename,
    Duplicate,
    Color(Option<usize>),
    ToggleNotifyDone,
    ToggleNotifyActivity,
}

/// The right-click menu of one tab.
pub fn context_menu(
    ui: &mut egui::Ui,
    p: &UiPalette,
    meta: &TabMeta,
    process: &str,
) -> Option<TabCommand> {
    let mut chosen = None;
    ui.set_min_width(210.0);
    if ui.button("Rename").clicked() {
        chosen = Some(TabCommand::Rename);
    }
    if ui.button("Duplicate").clicked() {
        chosen = Some(TabCommand::Duplicate);
    }
    ui.menu_button("Color", |ui| {
        if ui.radio(meta.color.is_none(), "None").clicked() {
            chosen = Some(TabCommand::Color(None));
        }
        for (index, (name, color)) in TAB_COLORS.iter().enumerate() {
            let label = RichText::new(format!("● {name}")).color(*color);
            if ui.radio(meta.color == Some(index), label).clicked() {
                chosen = Some(TabCommand::Color(Some(index)));
            }
        }
    });
    ui.separator();
    ui.label(
        RichText::new(format!("Current process: {process}"))
            .size(12.0)
            .color(p.mute32()),
    );
    ui.separator();
    let mut done = meta.notify_done;
    if crate::design_system::oxidite_checkbox(ui, p, &mut done, "Notify when done").changed() {
        chosen = Some(TabCommand::ToggleNotifyDone);
    }
    let mut activity = meta.notify_activity;
    if crate::design_system::oxidite_checkbox(ui, p, &mut activity, "Notify on activity").changed()
    {
        chosen = Some(TabCommand::ToggleNotifyActivity);
    }
    if chosen.is_some() {
        ui.close_menu();
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_each_finished_command_once() {
        let mut watch = JobWatch::default();
        watch.rebase(3, false);
        assert_eq!(watch.observe(3, false), None);
        assert_eq!(watch.observe(4, false).as_deref(), Some("Command"));
        assert_eq!(watch.observe(4, false), None);
        assert_eq!(watch.observe(4, true).as_deref(), Some("Session"));
        assert_eq!(watch.observe(4, true), None);
    }

    #[test]
    fn process_polling_covers_plain_shells_only() {
        let mut watch = JobWatch::default();
        assert_eq!(watch.observe_process(Some("make")), None);
        assert_eq!(watch.process(), Some("make"));
        assert_eq!(watch.observe_process(None).as_deref(), Some("make"));
        watch.observe(1, false);
        watch.observe_process(Some("make"));
        assert_eq!(
            watch.observe_process(None),
            None,
            "OSC 133 already reports it"
        );
    }
}
