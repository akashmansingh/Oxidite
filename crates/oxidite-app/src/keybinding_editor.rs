//! Settings -> Actions: removable keybind chips and an inline recorder for single and
//! multi-chord shortcuts.

use crate::i18n::tr;
use crate::keymap::{
    self, ACTIONS, AppAction, Keymap, KeymapOverrides, MAX_CHORDS, Sequence, sequence_label,
};
use crate::settings_ui::card_frame;
use crate::theme_sync::DesktopPrefs;
use crate::web_themes::UiPalette;
use eframe::egui::{self, Align, CornerRadius, Event, Key, Layout, Margin, RichText, Stroke};

/// A shortcut being recorded for one action.
#[derive(Debug)]
pub struct Recorder {
    pub action: AppAction,
    pub chords: Sequence,
    /// Set once the user tried to save a sequence that another action already uses.
    pub confirm: bool,
    hint: Option<&'static str>,
}

/// What a frame of key events asked the recorder to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Recorded {
    Keep,
    Save,
    Cancel,
}

impl Recorder {
    #[must_use]
    pub fn new(action: AppAction) -> Self {
        Self {
            action,
            chords: Vec::new(),
            confirm: false,
            hint: None,
        }
    }

    /// Takes the key events of one frame. `Esc` cancels and a plain `Enter` saves; anything
    /// else is added to the sequence.
    pub fn feed(&mut self, events: &[Event], held: egui::Modifiers) -> Recorded {
        for event in events {
            let Some((chord, repeat)) = keymap::chord_of(event, held) else {
                continue;
            };
            if repeat {
                continue;
            }
            let plain = !(chord.ctrl || chord.cmd || chord.alt || chord.shift);
            if plain && chord.key == Key::Escape {
                return Recorded::Cancel;
            }
            if plain && chord.key == Key::Enter && !self.chords.is_empty() {
                return Recorded::Save;
            }
            self.confirm = false;
            if self.chords.is_empty() && !chord.can_lead() {
                self.hint = Some("Start with Ctrl, Alt, Cmd or a function key.");
            } else if self.chords.len() < MAX_CHORDS {
                self.hint = None;
                self.chords.push(chord);
            }
        }
        Recorded::Keep
    }
}

fn label_of(action: AppAction) -> &'static str {
    ACTIONS
        .iter()
        .find(|a| a.0 == action)
        .map_or("another action", |a| a.2)
}

/// Saves the recording, or asks for confirmation if it takes another action's keys.
fn commit(recorder: &mut Option<Recorder>, overrides: &mut KeymapOverrides, force: bool) -> bool {
    let Some(rec) = recorder.as_mut() else {
        return false;
    };
    if rec.chords.is_empty() {
        return false;
    }
    let clash = !Keymap::new(overrides)
        .conflicts_with(rec.action, &rec.chords)
        .is_empty();
    if clash && !force {
        rec.confirm = true;
        return false;
    }
    keymap::bind(overrides, rec.action, rec.chords.clone());
    *recorder = None;
    true
}

fn chip_frame(p: &UiPalette, warn: bool) -> egui::Frame {
    egui::Frame::new()
        .fill(p.bg2_32())
        .stroke(Stroke::new(
            1.0_f32,
            if warn { p.warn32() } else { p.line32() },
        ))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(8, 3))
}

fn action_box_button(
    ui: &mut egui::Ui,
    p: &UiPalette,
    label: &str,
    enabled: bool,
) -> egui::Response {
    let btn = egui::Button::new(RichText::new(tr(label)).size(12.0).color(p.fg32()))
        .fill(p.bg2_32())
        .stroke(Stroke::new(1.0_f32, p.line32()))
        .corner_radius(CornerRadius::same(5))
        .min_size(egui::vec2(62.0, 26.0));
    ui.add_enabled(enabled, btn)
}

/// Draws the editor. Returns true when preferences changed and should be saved.
pub fn show(
    ui: &mut egui::Ui,
    p: &UiPalette,
    prefs: &mut DesktopPrefs,
    recorder: &mut Option<Recorder>,
) -> bool {
    let mut changed = false;

    // Read keys before any widget can react to them.
    if recorder.is_some() {
        let (events, held) = ui.input(|i| (i.events.clone(), i.modifiers));
        ui.ctx().input_mut(|i| {
            i.events.retain(|e| {
                !matches!(
                    e,
                    Event::Key { .. } | Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_)
                )
            });
        });
        match recorder.as_mut().map(|r| r.feed(&events, held)) {
            Some(Recorded::Cancel) => *recorder = None,
            Some(Recorded::Save) => {
                let force = recorder.as_ref().is_some_and(|r| r.confirm);
                changed |= commit(recorder, &mut prefs.keymap, force);
            }
            _ => {}
        }
    }

    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(tr("Wait for the next key of a sequence"))
                .size(12.5)
                .color(p.fg32()),
        );
        let mut secs = prefs.chord_timeout_ms as f32 / 1000.0;
        let drag = egui::DragValue::new(&mut secs)
            .range(0.3..=10.0)
            .speed(0.1)
            .suffix(" s");
        if ui.add(drag).changed() {
            prefs.chord_timeout_ms = (secs * 1000.0).round() as u64;
            changed = true;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let reset_btn = egui::Button::new(
                RichText::new(tr("Reset to defaults"))
                    .size(12.0)
                    .color(p.fg32()),
            )
            .fill(p.bg2_32())
            .stroke(Stroke::new(1.0_f32, p.line32()))
            .corner_radius(CornerRadius::same(5))
            .min_size(egui::vec2(124.0, 28.0));
            if ui.add(reset_btn).clicked() {
                prefs.keymap.clear();
                *recorder = None;
                changed = true;
            }
        });
    });
    ui.add_space(6.0);

    let map = Keymap::new(&prefs.keymap);
    let width = ui.available_width();
    for (action, ..) in ACTIONS {
        let action = *action;
        card_frame(p)
            .inner_margin(Margin::symmetric(16, 10))
            .show(ui, |ui| {
                let card_inner_w = (width - 34.0).max(160.0);
                ui.set_width(card_inner_w);
                let mut removed = None;
                let recording = recorder.as_ref().is_some_and(|r| r.action == action);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(label_of(action)))
                            .size(13.0)
                            .color(p.fg32()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if !recording && action_box_button(ui, p, "+ Add", true).clicked() {
                            *recorder = Some(Recorder::new(action));
                        }
                        let seqs: Vec<_> = map.of(action).enumerate().collect();
                        for (index, seq) in seqs.into_iter().rev() {
                            let clash = !map.conflicts_with(action, seq).is_empty();
                            chip_frame(p, clash).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    let close = egui::Button::new(
                                        RichText::new("×").size(12.5).color(p.mute32()),
                                    )
                                    .frame(false);
                                    if ui.add(close).on_hover_text(tr("Remove shortcut")).clicked()
                                    {
                                        removed = Some(index);
                                    }
                                    ui.label(
                                        RichText::new(sequence_label(seq))
                                            .monospace()
                                            .size(11.5)
                                            .color(p.fg32()),
                                    );
                                });
                            });
                        }
                    });
                });
                if let Some(index) = removed {
                    let list: Vec<Sequence> = map
                        .of(action)
                        .enumerate()
                        .filter(|(i, _)| *i != index)
                        .map(|(_, s)| s.clone())
                        .collect();
                    keymap::set_bindings(&mut prefs.keymap, action, &list);
                    changed = true;
                }
                if recorder.as_ref().is_some_and(|r| r.action == action) {
                    changed |= recording_row(ui, p, &map, recorder, &mut prefs.keymap);
                }
            });
        ui.add_space(5.0);
    }
    changed
}

fn recording_row(
    ui: &mut egui::Ui,
    p: &UiPalette,
    map: &Keymap,
    recorder: &mut Option<Recorder>,
    overrides: &mut KeymapOverrides,
) -> bool {
    let Some(rec) = recorder.as_ref() else {
        return false;
    };
    let (mut save, mut force, mut cancel) = (false, false, false);
    ui.horizontal_wrapped(|ui| {
        let shown = if rec.chords.is_empty() {
            tr("Press keys…").to_string()
        } else {
            sequence_label(&rec.chords)
        };
        chip_frame(p, rec.confirm).show(ui, |ui| {
            ui.label(RichText::new(shown).monospace().size(11.5).color(p.fg32()));
        });
        if rec.confirm {
            let others: Vec<_> = map
                .conflicts_with(rec.action, &rec.chords)
                .into_iter()
                .map(|action| tr(label_of(action)))
                .collect();
            ui.label(
                RichText::new(format!("Already used by {}", others.join(", ")))
                    .size(11.5)
                    .color(p.warn32()),
            );
            force = action_box_button(ui, p, "Replace", true).clicked();
        } else {
            save = action_box_button(ui, p, "Save", !rec.chords.is_empty()).clicked();
        }
        cancel = action_box_button(ui, p, "Cancel", true).clicked();
        let hint = rec
            .hint
            .unwrap_or("Enter saves, Esc cancels. Press more keys for a sequence.");
        ui.label(RichText::new(tr(hint)).size(11.0).color(p.mute32()));
    });
    if cancel {
        *recorder = None;
        false
    } else if save || force {
        commit(recorder, overrides, force)
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Modifiers;

    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn records_a_sequence_then_saves_on_enter() {
        let mut rec = Recorder::new(AppAction::NewTab);
        let none = Modifiers::NONE;
        assert_eq!(rec.feed(&[press(Key::C, none)], none), Recorded::Keep);
        assert!(rec.chords.is_empty(), "a bare key cannot lead");
        rec.feed(&[press(Key::A, Modifiers::CTRL), press(Key::C, none)], none);
        assert_eq!(sequence_label(&rec.chords), "Ctrl+A then C");
        assert_eq!(rec.feed(&[press(Key::Enter, none)], none), Recorded::Save);
        assert_eq!(
            rec.feed(&[press(Key::Escape, none)], none),
            Recorded::Cancel
        );
    }

    #[test]
    fn a_taken_sequence_needs_confirmation() {
        let mut overrides = KeymapOverrides::new();
        let mut recorder = Some(Recorder::new(AppAction::ToggleDiffPane));
        let taken = keymap::parse_sequence("Ctrl+Shift+T").unwrap();
        recorder.as_mut().unwrap().chords = taken;
        assert!(!commit(&mut recorder, &mut overrides, false));
        assert!(recorder.as_ref().unwrap().confirm && overrides.is_empty());
        assert!(commit(&mut recorder, &mut overrides, true));
        assert_eq!(Keymap::new(&overrides).of(AppAction::NewTab).count(), 0);
    }
}
