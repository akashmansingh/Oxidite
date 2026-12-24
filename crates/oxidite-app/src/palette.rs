//! Quick-jump Command Palette (`Ctrl+K`) for Oxidite.

use crate::theme_sync::to_color32;
use eframe::egui::{
    self, CornerRadius, Frame, Key, Margin, RichText, ScrollArea, Stroke, TextEdit,
};
use oxidite_theme::ThemeTokens;

#[derive(Debug, Clone)]
pub enum PaletteCommand {
    NewLocalTab,
    OpenSshModal,
    SplitHorizontal,
    SplitVertical,
    ToggleZoom,
    ToggleSidebar,
    ToggleGitDock,
    ToggleComposer,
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
        tokens: &ThemeTokens,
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

        let (up, down, enter) = ctx.input(|i| {
            (
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::Enter),
            )
        });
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
        let bg = to_color32(tokens.background_elevated);
        let border = to_color32(tokens.border_active);
        let accent = to_color32(tokens.accent_primary);
        let fg = to_color32(tokens.foreground_primary);
        let fg_muted = to_color32(tokens.foreground_secondary);

        egui::Window::new("Command Palette")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 72.0])
            .fixed_size([560.0, 360.0])
            .frame(
                Frame::window(&ctx.style())
                    .fill(bg)
                    .stroke(Stroke::new(1.0_f32, border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(12)),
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
                    .max_height(290.0)
                    .show(ui, |ui| {
                        if filtered.is_empty() {
                            ui.centered_and_justified(|ui| {
                                ui.label(RichText::new("No matching commands").color(fg_muted));
                            });
                            return;
                        }
                        for (idx, item) in filtered.iter().enumerate() {
                            let is_sel = idx == self.selected;
                            let row_fill = if is_sel {
                                to_color32(tokens.selection_background)
                            } else {
                                egui::Color32::TRANSPARENT
                            };
                            let resp = Frame::new()
                                .fill(row_fill)
                                .corner_radius(CornerRadius::same(4))
                                .inner_margin(Margin::symmetric(8, 5))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(item.category).size(11.0).color(accent),
                                        );
                                        ui.label(RichText::new(&item.title).size(13.0).color(fg));
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(&item.hint)
                                                        .size(11.5)
                                                        .color(fg_muted),
                                                );
                                            },
                                        );
                                    });
                                })
                                .response
                                .interact(egui::Sense::click());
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
