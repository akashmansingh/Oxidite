//! Searchable, filterable color scheme picker for Settings -> Appearance.

use crate::web_themes::{self, PaletteKind, UiPalette};
use eframe::egui::{
    self, CornerRadius, Margin, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, Vec2,
};
use oxidite_theme::base16::{base16_from_theme, to_base16_yaml};

const ROW_H: f32 = 34.0;
const GAP: f32 = 8.0;
const LIST_H: f32 = 252.0;

/// Search text and filters, kept while the app runs.
#[derive(Debug, Default)]
pub struct ThemePickerState {
    pub query: String,
    pub kind: Option<PaletteKind>,
    pub dark: Option<bool>,
    export_note: Option<String>,
}

/// Draws the picker and returns the id of a newly clicked scheme.
pub fn show(
    ui: &mut egui::Ui,
    p: &UiPalette,
    state: &mut ThemePickerState,
    current: &str,
) -> Option<String> {
    let mut picked = None;
    let width = ui.available_width() - 32.0;
    egui::Frame::new()
        .fill(p.bg3_32())
        .stroke(Stroke::new(1.0_f32, p.line32()))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(16, 14))
        .show(ui, |ui| {
            let width = width.max(180.0);
            ui.set_width(width);
            let selected = web_themes::palette_by_id(current);
            ui.label(
                RichText::new("Color scheme")
                    .font(crate::theme_sync::font_bold(13.5))
                    .color(p.fg32()),
            );
            ui.label(
                RichText::new(format!(
                    "Interface and terminal. Active: {}",
                    selected.label
                ))
                .size(12.0)
                .color(p.mute32()),
            );
            ui.add_space(6.0);
            ui.add(
                TextEdit::singleline(&mut state.query)
                    .hint_text("Search schemes…")
                    .desired_width(width),
            );
            ui.horizontal_wrapped(|ui| {
                for (label, kind) in [
                    ("All", None),
                    ("Built-in", Some(PaletteKind::BuiltIn)),
                    ("ANSI", Some(PaletteKind::Ansi)),
                    ("Base16", Some(PaletteKind::Base16)),
                ] {
                    ui.selectable_value(&mut state.kind, kind, label);
                }
                ui.separator();
                for (label, dark) in [("Any", None), ("Dark", Some(true)), ("Light", Some(false))] {
                    ui.selectable_value(&mut state.dark, dark, label);
                }
            });
            let hits = web_themes::filter_palettes(&state.query, state.kind, state.dark);
            ui.label(
                RichText::new(format!("{} schemes", hits.len()))
                    .size(11.0)
                    .color(p.mute32()),
            );

            let cols = if width >= 540.0 {
                4
            } else if width >= 380.0 {
                3
            } else {
                2
            };
            let cell_w = ((width - GAP * (cols - 1) as f32) / cols as f32)
                .floor()
                .max(88.0);
            ScrollArea::vertical()
                .id_salt("theme-picker-list")
                .max_height(LIST_H)
                .auto_shrink([false, true])
                .show_rows(ui, ROW_H, hits.len().div_ceil(cols), |ui, rows| {
                    for row in rows {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = GAP;
                            for entry in hits.iter().skip(row * cols).take(cols) {
                                let pal = entry.palette;
                                if swatch(ui, p, pal, cell_w, pal.id == current) {
                                    picked = Some(pal.id.to_string());
                                }
                            }
                        });
                    }
                });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Export as Base16").clicked() {
                    state.export_note = Some(match export_base16(selected) {
                        Ok(path) => format!("Saved {}", path.display()),
                        Err(e) => format!("Export failed: {e}"),
                    });
                }
                ui.label(
                    RichText::new(
                        "Your own Base16 .yaml files in the themes folder load at launch.",
                    )
                    .size(11.0)
                    .color(p.mute32()),
                );
            });
            if let Some(note) = &state.export_note {
                ui.label(RichText::new(note).size(11.0).color(p.mute32()));
            }
        });
    picked
}

fn export_base16(pal: &UiPalette) -> std::io::Result<std::path::PathBuf> {
    let dir = crate::gateway::oxidite_data_dir().join("exports");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.yaml", pal.id));
    let colors = base16_from_theme(&pal.to_oxidite_theme());
    std::fs::write(&path, to_base16_yaml(pal.label, &colors))?;
    Ok(path)
}

/// One scheme: its background, name in its foreground, and six of its hues.
fn swatch(ui: &mut egui::Ui, p: &UiPalette, pal: &UiPalette, width: f32, selected: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, ROW_H), Sense::click());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(6), pal.bg32());
    let edge = if selected {
        Stroke::new(2.0_f32, p.acc32())
    } else if resp.hovered() {
        Stroke::new(1.0_f32, p.mute32())
    } else {
        Stroke::new(1.0_f32, p.line32())
    };
    painter.rect_stroke(rect, CornerRadius::same(6), edge, egui::StrokeKind::Inside);
    let label = Rect::from_min_max(
        Pos2::new(rect.left() + 8.0, rect.top() + 2.0),
        Pos2::new(rect.right() - 6.0, rect.bottom() - 9.0),
    );
    painter.with_clip_rect(label).text(
        Pos2::new(label.left(), label.center().y),
        egui::Align2::LEFT_CENTER,
        pal.label,
        egui::FontId::proportional(11.5),
        pal.fg32(),
    );
    for (i, color) in pal.ansi[1..7].iter().enumerate() {
        painter.circle_filled(
            Pos2::new(rect.left() + 11.0 + i as f32 * 9.0, rect.bottom() - 7.0),
            3.0,
            UiPalette::c32(*color),
        );
    }
    resp.on_hover_text(pal.label).clicked()
}
