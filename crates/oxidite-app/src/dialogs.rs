//! Small windows drawn over the app: yes/no questions and the tab switcher.

use crate::i18n::tr;
use crate::settings_ui::menu_row;
use crate::web_themes::UiPalette;
use eframe::egui::{self, Color32, CornerRadius, Frame, Key, Margin, RichText, Sense, Stroke};

fn panel(p: &UiPalette) -> Frame {
    Frame::new()
        .fill(p.bg3_32())
        .stroke(Stroke::new(1.0_f32, p.line32()))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(16))
}

/// Dims the app and blocks clicks on it.
fn backdrop(ctx: &egui::Context, id: &str) {
    let screen = ctx.screen_rect();
    egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
            ui.painter().rect_filled(
                rect,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(0, 0, 0, 170),
            );
        });
}

/// `Some(true)` to go ahead, `Some(false)` to drop it, `None` while still open. Enter does
/// not confirm, so a key already on its way to the shell cannot approve anything.
pub fn confirm(
    ctx: &egui::Context,
    p: &UiPalette,
    title: &str,
    body: &str,
    preview: Option<&str>,
    go_label: &str,
) -> Option<bool> {
    backdrop(ctx, "oxidite-confirm-backdrop");
    ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
    let mut answer = ctx.input(|i| i.key_pressed(Key::Escape)).then_some(false);
    egui::Area::new(egui::Id::new("oxidite-confirm"))
        .order(egui::Order::Tooltip)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            panel(p).show(ui, |ui| {
                ui.set_width(420.0);
                ui.label(
                    RichText::new(tr(title))
                        .font(crate::theme_sync::font_bold(15.0))
                        .color(p.fg32()),
                );
                ui.add_space(6.0);
                ui.label(RichText::new(body).size(12.5).color(p.mute32()));
                if let Some(preview) = preview {
                    ui.add_space(8.0);
                    let text = RichText::new(preview).monospace().color(p.fg32());
                    ui.add(egui::Label::new(text).wrap());
                }
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    let go = egui::Button::new(RichText::new(tr(go_label)).color(p.on_acc32()))
                        .fill(p.acc32())
                        .stroke(Stroke::new(1.0_f32, p.acc32()))
                        .corner_radius(CornerRadius::same(5))
                        .min_size(egui::vec2(96.0, 30.0));
                    if ui.add(go).clicked() {
                        answer = Some(true);
                    }
                    let cancel = egui::Button::new(RichText::new(tr("Cancel")).color(p.fg32()))
                        .fill(p.bg2_32())
                        .stroke(Stroke::new(1.0_f32, p.line32()))
                        .corner_radius(CornerRadius::same(5))
                        .min_size(egui::vec2(96.0, 30.0));
                    if ui.add(cancel).clicked() {
                        answer = Some(false);
                    }
                });
            });
        });
    answer
}

/// The list shown while Ctrl is held. Returns the row that was clicked.
pub fn tab_switcher(
    ctx: &egui::Context,
    p: &UiPalette,
    titles: &[String],
    chosen: usize,
) -> Option<usize> {
    let mut clicked = None;
    egui::Area::new(egui::Id::new("oxidite-tab-switcher"))
        .order(egui::Order::Tooltip)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            panel(p).show(ui, |ui| {
                ui.set_width(320.0);
                egui::ScrollArea::vertical()
                    .max_height(360.0)
                    .show(ui, |ui| {
                        for (index, title) in titles.iter().enumerate() {
                            let row = menu_row(ui, p, index == chosen, title);
                            if index == chosen {
                                row.scroll_to_me(None);
                            }
                            if row.clicked() {
                                clicked = Some(index);
                            }
                        }
                    });
            });
        });
    clicked
}
