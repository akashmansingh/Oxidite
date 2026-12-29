//! The one look every settings page shares: a row card with the title and description on the
//! left and the control on the right, an On/Off switch, and a dropdown that marks the chosen row.

use crate::i18n::tr;
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Align, CornerRadius, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, Vec2,
};

/// The frame behind every settings card.
pub fn card_frame(p: &UiPalette) -> Frame {
    Frame::new()
        .fill(p.bg3_32())
        .stroke(Stroke::new(1.0_f32, p.line32()))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(16, 14))
}

/// Group title above a set of cards.
pub fn heading(ui: &mut egui::Ui, p: &UiPalette, title: &str) {
    ui.add_space(10.0);
    ui.label(
        RichText::new(tr(title))
            .font(crate::theme_sync::font_bold(14.0))
            .color(p.fg32()),
    );
    ui.add_space(6.0);
}

/// One setting. An empty `desc` gives a single-line card.
pub fn setting_card(
    ui: &mut egui::Ui,
    p: &UiPalette,
    title: &str,
    desc: &str,
    ctrl_w: f32,
    add_control: impl FnOnce(&mut egui::Ui) -> bool,
) -> bool {
    let mut changed = false;
    let card_w = ui.available_width();
    card_frame(p).show(ui, |ui| {
        let inner_w = (card_w - 34.0).max(160.0);
        ui.set_width(inner_w);
        let eff_ctrl_w = if ctrl_w > 120.0 {
            ctrl_w.min((inner_w * 0.48).max(140.0))
        } else {
            ctrl_w.min((inner_w * 0.40).max(80.0))
        };
        let left_w = (inner_w - eff_ctrl_w - 14.0).max(120.0);
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(left_w, 0.0),
                Layout::top_down(Align::LEFT),
                |ui| {
                    ui.set_width(left_w);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let title = RichText::new(tr(title)).size(13.5).color(p.fg32());
                    ui.add(egui::Label::new(title).wrap());
                    if !desc.is_empty() {
                        let desc = RichText::new(tr(desc)).size(11.5).color(p.mute32());
                        ui.add(egui::Label::new(desc).wrap());
                    }
                },
            );
            ui.allocate_ui_with_layout(
                Vec2::new(eff_ctrl_w, 28.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.set_max_width(eff_ctrl_w);
                    changed = add_control(ui);
                },
            );
        });
    });
    ui.add_space(5.0);
    changed
}

/// On/Off switch, with the word to the left of it.
pub fn pill_toggle(ui: &mut egui::Ui, p: &UiPalette, value: &mut bool) -> bool {
    let mut changed = false;
    // The parent lays out right to left, so the switch is added first.
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(40.0, 20.0), Sense::click());
    if resp.clicked() {
        *value = !*value;
        changed = true;
    }
    let (fill, edge, knob) = if *value {
        (p.acc32(), p.acc32(), p.on_acc32())
    } else {
        (p.bg2_32(), p.mute32(), p.mute32())
    };
    ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0_f32, edge),
        egui::StrokeKind::Inside,
    );
    let x = if *value {
        rect.right() - 10.0
    } else {
        rect.left() + 10.0
    };
    ui.painter()
        .circle_filled(Pos2::new(x, rect.center().y), 6.5, knob);
    ui.add_space(4.0);
    ui.label(
        RichText::new(tr(if *value { "On" } else { "Off" }))
            .size(12.5)
            .color(p.fg32()),
    );
    changed
}

/// A row inside a dropdown: the chosen one is shaded and carries an accent bar.
pub fn menu_row(ui: &mut egui::Ui, p: &UiPalette, chosen: bool, label: &str) -> egui::Response {
    menu_row_indented(ui, p, chosen, label, 14.0)
}

/// `menu_row` with room before the label, for an icon.
pub fn menu_row_indented(
    ui: &mut egui::Ui,
    p: &UiPalette,
    chosen: bool,
    label: &str,
    indent: f32,
) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(12.5),
        p.fg32(),
    );
    let width = (galley.size().x + indent + 14.0).max(ui.available_width());
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click());
    if chosen || resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(4), p.line32());
    }
    if chosen {
        let bar = Rect::from_min_size(
            Pos2::new(rect.left() + 1.0, rect.center().y - 8.0),
            Vec2::new(3.0, 16.0),
        );
        ui.painter()
            .rect_filled(bar, CornerRadius::same(2), p.acc32());
    }
    ui.painter().galley(
        Pos2::new(
            rect.left() + indent,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        p.fg32(),
    );
    resp
}

/// Dropdown over `(stored value, label)` pairs.
pub fn dropdown<K: AsRef<str>, L: AsRef<str>>(
    ui: &mut egui::Ui,
    p: &UiPalette,
    id: &str,
    width: f32,
    choices: &[(K, L)],
    value: &mut String,
) -> bool {
    let mut changed = false;
    let selected = choices
        .iter()
        .find(|(key, _)| key.as_ref() == value.as_str())
        .or_else(|| choices.first())
        .map_or("", |(_, label)| tr(label.as_ref()));
    let bounded_w = width.min(ui.available_width().max(120.0));
    egui::ComboBox::from_id_salt(id)
        .width(bounded_w)
        .truncate()
        .selected_text(selected)
        .show_ui(ui, |ui| {
            for (key, label) in choices {
                let chosen = key.as_ref() == value.as_str();
                if menu_row(ui, p, chosen, tr(label.as_ref())).clicked() {
                    *value = key.as_ref().to_string();
                    changed = true;
                }
            }
        });
    changed
}
