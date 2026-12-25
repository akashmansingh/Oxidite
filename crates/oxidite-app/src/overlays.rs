//! Standalone overlay, status bar, empty stage, activity rail, and modal UI components.

use crate::core_state::{ActivityItem, ShareModalState};
use crate::design_system::{self, DesignTokens};
use crate::theme_sync;
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Align, Color32, CornerRadius, CursorIcon, Frame, Key, Layout, Margin, Order, Pos2,
    RichText, ScrollArea, Sense, Stroke, TextureHandle, Vec2,
};
use std::collections::VecDeque;
use std::time::Duration;

/// View-model driving the bottom connection status bar.
pub struct StatusBarModel<'a> {
    pub a_state: &'a str,
    pub b_state: &'a str,
    pub target_lbl: &'a str,
    pub msg_txt: &'a str,
    pub kib: u64,
    pub viewer_mode: bool,
    pub viewers_cnt: usize,
    pub can_reclaim: bool,
    pub ui_zoom: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusBarAction {
    ReclaimControl,
    ZoomReset,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareModalAction {
    Create,
    Revoke(String),
}

/// Renders the dotted empty stage (`18x18` dot matrix) and left-aligned `"Nothing attached"` prompt.
pub fn show_empty_stage(ui: &mut egui::Ui, p: &UiPalette, dot_grid_tex: &TextureHandle) {
    let empty_rect = ui.available_rect_before_wrap();
    ui.allocate_rect(empty_rect, Sense::hover());
    design_system::paint_dotted_stage(ui.painter(), empty_rect, dot_grid_tex, p);
    let painter = ui.painter().with_clip_rect(empty_rect);
    let tx = empty_rect.left() + 32.0;
    let mid_y = empty_rect.center().y;
    painter.text(
        Pos2::new(tx, mid_y - 4.0),
        egui::Align2::LEFT_BOTTOM,
        "Nothing attached",
        theme_sync::font_bold(24.0),
        p.fg32(),
    );
    painter.text(
        Pos2::new(tx, mid_y + 4.0),
        egui::Align2::LEFT_TOP,
        "Pick a session on the left, or press + to start one.",
        egui::FontId::proportional(13.5),
        p.mute32(),
    );
}

/// Renders the bottom status bar (`#oxidite-bar`) with connection chain, state text, viewers, and zoom pill.
pub fn show_status_bar(
    ctx: &egui::Context,
    p: &UiPalette,
    model: &StatusBarModel<'_>,
) -> Option<StatusBarAction> {
    let mut action = None;
    egui::TopBottomPanel::bottom("oxidite-bar")
        .exact_height(DesignTokens::STATUS_BAR_H)
        .frame(design_system::panel_frame(p.bg32()).inner_margin(Margin::symmetric(12, 4)))
        .show(ctx, |ui| {
            let br = ui.max_rect();
            design_system::hairline_h(ui.painter(), br, br.top(), p);
            ui.horizontal_centered(|ui| {
                draw_chain_status(ui, p, model.a_state, model.b_state, model.target_lbl);
                ui.add_space(10.0);

                ui.label(
                    RichText::new(model.msg_txt)
                        .monospace()
                        .size(11.5)
                        .color(p.fg32()),
                );

                if model.viewers_cnt > 0 || model.viewer_mode {
                    let pill_txt = if model.viewer_mode {
                        format!(
                            "Read-only{}",
                            if model.viewers_cnt > 1 {
                                format!(" · {} watching", model.viewers_cnt)
                            } else {
                                String::new()
                            }
                        )
                    } else {
                        format!("{} viewing", model.viewers_cnt)
                    };
                    Frame::new()
                        .fill(p.bg2_32())
                        .stroke(Stroke::new(1.0_f32, p.line32()))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(6, 1))
                        .show(ui, |ui| {
                            ui.label(RichText::new(pill_txt).monospace().size(10.5).color(
                                if model.viewer_mode {
                                    p.warn32()
                                } else {
                                    p.mute32()
                                },
                            ));
                        });
                }

                if model.viewer_mode && model.can_reclaim {
                    let rbtn = egui::Button::new(
                        RichText::new("Reclaim control").size(11.5).color(p.fg32()),
                    )
                    .fill(Color32::TRANSPARENT)
                    .stroke(Stroke::new(1.0_f32, p.warn32()));
                    if ui.add(rbtn).clicked() {
                        action = Some(StatusBarAction::ReclaimControl);
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    ui.label(
                        RichText::new(format!("{} KiB", model.kib))
                            .monospace()
                            .size(11.5)
                            .color(p.mute32()),
                    );
                    let z_pct = (model.ui_zoom * 100.0).round() as u32;
                    let z_btn = egui::Button::new(
                        RichText::new(format!("{z_pct}%"))
                            .monospace()
                            .size(11.0)
                            .color(p.mute32()),
                    )
                    .fill(Color32::TRANSPARENT)
                    .stroke(Stroke::new(1.0_f32, p.line32()))
                    .corner_radius(CornerRadius::same(4));
                    if ui
                        .add(z_btn)
                        .on_hover_text("UI zoom (Ctrl+= / Ctrl+- / click or Ctrl+0 for 70%)")
                        .clicked()
                    {
                        action = Some(StatusBarAction::ZoomReset);
                    }
                });
            });
        });
    action
}

/// Renders the `#act` Activity feed in the bottom portion of the left rail and returns a clicked `session_id`.
pub fn show_activity_sidebar(
    ui: &mut egui::Ui,
    p: &UiPalette,
    activity_log: &VecDeque<ActivityItem>,
) -> Option<String> {
    let (hr, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
    ui.painter().line_segment(
        [
            Pos2::new(hr.left(), hr.top()),
            Pos2::new(hr.right(), hr.top()),
        ],
        Stroke::new(1.0_f32, p.line32()),
    );
    ui.painter().line_segment(
        [
            Pos2::new(hr.left(), hr.bottom()),
            Pos2::new(hr.right(), hr.bottom()),
        ],
        Stroke::new(1.0_f32, p.line32()),
    );
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(hr.shrink2(Vec2::new(12.0, 0.0))),
        |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(
                    RichText::new("Activity")
                        .font(theme_sync::font_bold(14.0))
                        .color(p.fg32()),
                );
                if !activity_log.is_empty() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{} events", activity_log.len()))
                                .monospace()
                                .size(10.5)
                                .color(p.mute32()),
                        );
                    });
                }
            });
        },
    );

    let mut focus_sid: Option<String> = None;
    ScrollArea::vertical()
        .id_salt("oxidite-act-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if activity_log.is_empty() {
                Frame::new()
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Session updates appear here.")
                                .size(11.5)
                                .color(p.mute32()),
                        );
                    });
                return;
            }
            for item in activity_log.iter().rev() {
                let dot_col = match item.state_kind.as_str() {
                    "Running" => p.addbar32(),
                    "Reconnecting" | "Degraded" => p.warn32(),
                    "Failed" | "Exited" => p.delbar32(),
                    _ => p.mute32(),
                };
                let (r, resp) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 38.0), Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(r, 0, p.bg2_32());
                }
                ui.painter()
                    .circle_filled(Pos2::new(r.left() + 14.0, r.center().y), 3.8, dot_col);
                ui.painter().with_clip_rect(r).text(
                    Pos2::new(r.left() + 26.0, r.top() + 5.0),
                    egui::Align2::LEFT_TOP,
                    &item.title,
                    theme_sync::font_bold(12.5),
                    p.fg32(),
                );
                ui.painter().with_clip_rect(r).text(
                    Pos2::new(r.left() + 26.0, r.top() + 20.5),
                    egui::Align2::LEFT_TOP,
                    &item.detail,
                    egui::FontId::monospace(10.5),
                    p.mute32(),
                );
                if resp.clicked()
                    && let Some(ref sid) = item.session_id
                {
                    focus_sid = Some(sid.clone());
                }
            }
        });
    focus_sid
}

/// Renders the Share Session modal dialog and returns any user-triggered async operation.
pub fn show_share_modal(
    ctx: &egui::Context,
    p: &UiPalette,
    state: &mut ShareModalState,
    can_generate: bool,
) -> Option<ShareModalAction> {
    if !state.open {
        return None;
    }
    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        state.open = false;
        return None;
    }
    let mut close = false;
    let mut create_now = false;
    let mut revoke_tok: Option<String> = None;

    let sr = ctx.screen_rect();
    egui::Area::new(egui::Id::new("oxidite-share-backdrop"))
        .order(Order::Middle)
        .fixed_pos(sr.min)
        .show(ctx, |ui| {
            let (bg_r, resp) = ui.allocate_exact_size(sr.size(), Sense::click());
            ui.painter()
                .rect_filled(bg_r, 0, Color32::from_rgba_unmultiplied(0, 0, 0, 150));
            if resp.clicked() {
                state.open = false;
            }
        });
    if !state.open {
        return None;
    }
    let share_w = (sr.width() - 32.0).clamp(340.0, 460.0);
    let share_h = (sr.height() - 36.0).clamp(280.0, 360.0);
    egui::Window::new("Share session")
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .order(Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .fixed_size([share_w, share_h])
        .frame(
            Frame::window(&ctx.style())
                .fill(p.bg32())
                .stroke(Stroke::new(1.0_f32, p.line32()))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(22)),
        )
        .show(ctx, |ui| {
            ui.label(
                RichText::new("Share session")
                    .strong()
                    .size(19.0)
                    .color(p.fg32()),
            );
            ui.label(
                RichText::new(
                    "Generate a scoped, expiring share link. Viewers cannot type or run commands.",
                )
                .size(12.5)
                .color(p.mute32()),
            );
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                ui.label("Permission:");
                ui.selectable_value(&mut state.mode, "viewer".into(), "Viewer (read-only)");
                ui.selectable_value(&mut state.mode, "writer".into(), "Writer (interactive)");
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Expires:");
                ui.selectable_value(&mut state.ttl_secs, 600, "10 min");
                ui.selectable_value(&mut state.ttl_secs, 3600, "1 hour");
                ui.selectable_value(&mut state.ttl_secs, 86400, "24 hours");
            });
            ui.add_space(10.0);

            if let Some(ref err) = state.error {
                ui.label(RichText::new(err).color(p.delbar32()));
                ui.add_space(6.0);
            }

            ScrollArea::vertical()
                .id_salt("share-links-list")
                .max_height(130.0)
                .show(ui, |ui| {
                    for (tok, summary, ttl) in &state.shares {
                        Frame::new()
                            .fill(p.bg2_32())
                            .stroke(Stroke::new(1.0_f32, p.line32()))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(8, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("{summary} ({ttl}s)"))
                                            .monospace()
                                            .size(11.0)
                                            .color(p.fg32()),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.small_button("Revoke").clicked() {
                                            revoke_tok = Some(tok.clone());
                                        }
                                    });
                                });
                            });
                        ui.add_space(4.0);
                    }
                });

            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let gen_btn =
                    egui::Button::new(RichText::new("Generate link").strong().color(p.bg32()))
                        .fill(p.fg32());
                if ui
                    .add_enabled(can_generate && !state.busy, gen_btn)
                    .clicked()
                {
                    create_now = true;
                }
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        });

    if close {
        state.open = false;
    }
    if create_now {
        Some(ShareModalAction::Create)
    } else {
        revoke_tok.map(ShareModalAction::Revoke)
    }
}

/// Renders the Keyboard Shortcuts reference modal.
pub fn show_help_modal(ctx: &egui::Context, p: &UiPalette, help_open: &mut bool) {
    if !*help_open {
        return;
    }
    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        *help_open = false;
        return;
    }
    let mut close = false;
    let sr = ctx.screen_rect();
    egui::Area::new(egui::Id::new("oxidite-help-backdrop"))
        .order(Order::Middle)
        .fixed_pos(sr.min)
        .show(ctx, |ui| {
            let (bg_r, resp) = ui.allocate_exact_size(sr.size(), Sense::click());
            ui.painter()
                .rect_filled(bg_r, 0, Color32::from_rgba_unmultiplied(0, 0, 0, 150));
            if resp.clicked() {
                *help_open = false;
            }
        });
    if !*help_open {
        return;
    }
    let help_w = (sr.width() - 32.0).clamp(320.0, 460.0);
    let help_h = (sr.height() - 36.0).clamp(260.0, 380.0);
    egui::Window::new("Keyboard shortcuts")
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .order(Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .fixed_size([help_w, help_h])
        .frame(design_system::modal_frame(p).inner_margin(Margin::same(22)))
        .show(ctx, |ui| {
            ui.label(
                RichText::new("Keyboard shortcuts")
                    .strong()
                    .size(19.0)
                    .color(p.fg32()),
            );
            ui.add_space(10.0);
            for (keys, desc) in [
                ("Ctrl+K / Ctrl+Shift+P", "Command palette"),
                ("Alt+Shift+N / Ctrl+Shift+T", "New session / Quick shell"),
                ("Ctrl+Shift+D / Alt+Shift+D", "Split terminal right"),
                ("Ctrl+Shift+E / Alt+Shift+S", "Split terminal down"),
                ("Ctrl+Shift+F", "Search scrollback"),
                ("Ctrl+Shift+Z / Alt+Shift+Z", "Focus mode"),
                ("Ctrl+Shift+B", "Toggle Workspaces sidebar"),
                ("Ctrl+Shift+G", "Toggle Changes dock"),
                ("Ctrl+Shift+L / Ctrl+Space", "Toggle Raw terminal / Blocks"),
                ("Ctrl+= / Ctrl+- / Ctrl+0", "Zoom in / out / reset to 70%"),
                ("Ctrl+,", "Settings & Appearance"),
                ("Ctrl+Shift+C / V", "Copy selection / Paste"),
            ] {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(keys).monospace().size(12.0).color(p.acc32()));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(desc).size(12.5).color(p.fg32()));
                    });
                });
                ui.add_space(4.0);
            }
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Done").clicked() {
                    close = true;
                }
            });
        });
    if close {
        *help_open = false;
    }
}

/// Handles borderless viewport edge dragging when not maximized.
pub fn handle_borderless_window_resize(ctx: &egui::Context) {
    let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    if is_max {
        return;
    }
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let sr = ctx.screen_rect();
    const EDGE: f32 = 4.5;
    let left = pos.x <= sr.left() + EDGE;
    let right = pos.x >= sr.right() - EDGE;
    let top = pos.y <= sr.top() + EDGE;
    let bottom = pos.y >= sr.bottom() - EDGE;

    let hit = match (left, right, top, bottom) {
        (true, _, true, _) => Some((
            egui::ResizeDirection::NorthWest,
            CursorIcon::ResizeNorthWest,
        )),
        (_, true, true, _) => Some((
            egui::ResizeDirection::NorthEast,
            CursorIcon::ResizeNorthEast,
        )),
        (true, _, _, true) => Some((
            egui::ResizeDirection::SouthWest,
            CursorIcon::ResizeSouthWest,
        )),
        (_, true, _, true) => Some((
            egui::ResizeDirection::SouthEast,
            CursorIcon::ResizeSouthEast,
        )),
        (true, _, _, _) => Some((egui::ResizeDirection::West, CursorIcon::ResizeWest)),
        (_, true, _, _) => Some((egui::ResizeDirection::East, CursorIcon::ResizeEast)),
        (_, _, true, _) => Some((egui::ResizeDirection::North, CursorIcon::ResizeNorth)),
        (_, _, _, true) => Some((egui::ResizeDirection::South, CursorIcon::ResizeSouth)),
        _ => None,
    };

    if let Some((dir, icon)) = hit {
        ctx.set_cursor_icon(icon);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        }
    }
}

fn draw_chain_status(
    ui: &mut egui::Ui,
    p: &UiPalette,
    a_state: &str,
    b_state: &str,
    target_label: &str,
) {
    let draw_node = |ui: &mut egui::Ui, txt: &str, max_w: f32| {
        let clipped: String = if txt.chars().count() > 14 {
            format!("{}…", txt.chars().take(12).collect::<String>())
        } else {
            txt.to_string()
        };
        let galley =
            ui.painter()
                .layout_no_wrap(clipped, egui::FontId::monospace(11.0), p.mute32());
        let w = (galley.size().x + 12.0).min(max_w);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 18.0), Sense::hover());
        ui.painter().rect_stroke(
            rect,
            0,
            Stroke::new(1.0_f32, p.line32()),
            egui::StrokeKind::Inside,
        );
        ui.painter().with_clip_rect(rect).galley(
            Pos2::new(rect.left() + 6.0, rect.center().y - galley.size().y * 0.5),
            galley,
            p.mute32(),
        );
    };

    let t = ui.input(|i| i.time) as f32;
    let draw_link = |ui: &mut egui::Ui, st: &str, col_ok: Color32| {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(34.0, 12.0), Sense::hover());
        let y = rect.center().y;
        let col = match st {
            "ok" => col_ok,
            "retry" | "warn" => p.warn32(),
            _ => p.delbar32(),
        };
        if st == "down" {
            let gap = 6.0;
            let seg = (rect.width() - gap) * 0.5;
            ui.painter().line_segment(
                [Pos2::new(rect.left(), y), Pos2::new(rect.left() + seg, y)],
                Stroke::new(2.5_f32, col),
            );
            ui.painter().line_segment(
                [Pos2::new(rect.right() - seg, y), Pos2::new(rect.right(), y)],
                Stroke::new(2.5_f32, col),
            );
        } else {
            ui.ctx().request_repaint_after(Duration::from_millis(90));
            let phase = ((t * 16.0) % 12.0) - 12.0;
            let mut x = rect.left() + phase;
            let clipped = ui.painter().with_clip_rect(rect);
            while x < rect.right() {
                let x0 = x.max(rect.left());
                let x1 = (x + 7.0).min(rect.right());
                if x1 > x0 {
                    clipped.line_segment(
                        [Pos2::new(x0, y), Pos2::new(x1, y)],
                        Stroke::new(2.2_f32, col),
                    );
                }
                x += 12.0;
            }
        }
    };

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        draw_node(ui, "you", 72.0);
        draw_link(ui, a_state, p.acc32());
        draw_node(ui, "gateway", 84.0);
        draw_link(ui, b_state, p.acc2_32());
        draw_node(ui, target_label, 118.0);
    });
}
