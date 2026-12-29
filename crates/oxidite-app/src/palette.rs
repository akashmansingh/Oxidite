//! Quick-jump Command Palette (`Ctrl+Shift+P`, or `Cmd+K` on macOS).

use crate::web_themes::UiPalette;
use eframe::egui::{
    self, CornerRadius, Frame, Key, Margin, RichText, ScrollArea, Stroke, TextEdit,
};

#[derive(Debug, Clone)]
pub enum PaletteCommand {
    NewLocalTab,
    OpenNewSessionModal,
    SplitHorizontal,
    SplitVertical,
    ToggleZoom,
    ToggleSidebar,
    ToggleDiffPane,
    ToggleGitDock,
    ToggleComposer,
    ToggleBroadcast,
    OpenInWinScp,
    SearchScrollback,
    OpenHelp,
    OpenSettings(Option<&'static str>),
    SwitchTheme(String),
    FocusSession(String),
}

#[derive(Debug, Clone)]
pub struct PaletteEntry {
    pub title: String,
    pub category: &'static str,
    pub hint: String,
    pub command: PaletteCommand,
}

#[derive(Default)]
pub struct PaletteState {
    pub open: bool,
    pub query: String,
    pub selected: usize,
    focus_input: bool,
}

impl PaletteState {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        if self.open {
            self.query.clear();
            self.selected = 0;
            self.focus_input = true;
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        p: &UiPalette,
        entries: &[PaletteEntry],
    ) -> Option<PaletteCommand> {
        if !self.open {
            return None;
        }

        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.open = false;
            return None;
        }

        let needle = self.query.trim().to_ascii_lowercase();
        let filtered: Vec<&PaletteEntry> = entries
            .iter()
            .filter(|e| {
                needle.is_empty()
                    || e.title.to_ascii_lowercase().contains(&needle)
                    || e.category.to_ascii_lowercase().contains(&needle)
                    || e.hint.to_ascii_lowercase().contains(&needle)
            })
            .collect();

        if !filtered.is_empty() {
            if self.selected >= filtered.len() {
                self.selected = filtered.len() - 1;
            }
        } else {
            self.selected = 0;
        }

        let (up, down, enter) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, Key::ArrowDown),
                i.key_pressed(Key::Enter),
            )
        });
        let moved = up || down;
        if up && !filtered.is_empty() {
            self.selected = self.selected.saturating_sub(1);
        }
        if down && !filtered.is_empty() {
            self.selected = (self.selected + 1).min(filtered.len() - 1);
        }
        if enter && let Some(item) = filtered.get(self.selected) {
            self.open = false;
            return Some(item.command.clone());
        }

        let mut picked = None;
        let sr = ctx.screen_rect();
        let pal_w = (sr.width() - 32.0).clamp(320.0, 560.0);
        let pal_h = (sr.height() - 96.0).clamp(240.0, 380.0);
        egui::Window::new("Command Palette")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 64.0])
            .fixed_size([pal_w, pal_h])
            .frame(
                Frame::window(&ctx.style())
                    .fill(p.bg32())
                    .stroke(Stroke::new(1.0_f32, p.mute32()))
                    .corner_radius(CornerRadius::same(0))
                    .inner_margin(Margin::same(14)),
            )
            .show(ctx, |ui| {
                let edit = ui.add(
                    TextEdit::singleline(&mut self.query)
                        .desired_width(f32::INFINITY)
                        .hint_text("Type a command, session, settings page, or theme…"),
                );
                if self.focus_input {
                    edit.request_focus();
                    self.focus_input = false;
                }
                ui.add_space(6.0);
                ui.separator();

                ScrollArea::vertical()
                    .id_salt("oxidite-palette-list")
                    .max_height((pal_h - 68.0).max(160.0))
                    .show(ui, |ui| {
                        if filtered.is_empty() {
                            ui.centered_and_justified(|ui| {
                                ui.label(
                                    RichText::new("No matching commands or tabs.")
                                        .color(p.mute32()),
                                );
                            });
                            return;
                        }
                        for (idx, item) in filtered.iter().enumerate() {
                            let is_sel = idx == self.selected;
                            let row_fill = if is_sel {
                                UiPalette::mix(p.acc, p.bg3, 0.20)
                            } else {
                                egui::Color32::TRANSPARENT
                            };
                            let resp = Frame::new()
                                .fill(row_fill)
                                .corner_radius(CornerRadius::same(5))
                                .inner_margin(Margin::symmetric(8, 6))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(item.category)
                                                .monospace()
                                                .size(11.0)
                                                .color(p.acc32()),
                                        );
                                        ui.label(
                                            RichText::new(&item.title).size(13.0).color(p.fg32()),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(&item.hint)
                                                        .monospace()
                                                        .size(11.5)
                                                        .color(p.mute32()),
                                                );
                                            },
                                        );
                                    });
                                })
                                .response
                                .interact(egui::Sense::click());
                            if is_sel && moved {
                                resp.scroll_to_me(Some(egui::Align::Center));
                            }
                            if resp.clicked() {
                                picked = Some(item.command.clone());
                            }
                        }
                    });
            });

        if picked.is_some() {
            self.open = false;
        }
        picked
    }
}
