//! Standalone overlay, status bar, empty stage, activity rail, and modal UI components.

use crate::core_state::ActivityItem;
use crate::design_system::{self, DesignTokens};
use crate::icons::{self, IconAtlas, IconName};
use crate::keymap::{ACTIONS, AppAction, Keymap, sequence_label};
use crate::theme_sync;
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Align, Color32, CornerRadius, CursorIcon, Frame, Key, Layout, Margin, Order, Pos2, Rect,
    RichText, ScrollArea, Sense, Stroke, TextEdit, TextureHandle, Vec2,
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
    /// Chords typed so far of an unfinished shortcut.
    pub pending_keys: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusBarAction {
    ReclaimControl,
    ZoomReset,
}

/// Configuration for drawing Waveterminal-style rounded split-pane chrome.
pub struct SplitPaneChromeSpec<'a> {
    pub pane_id: u64,
    pub rect: Rect,
    pub title: &'a str,
    pub is_active: bool,
    pub is_zoomed: bool,
    pub active_agent: Option<&'a str>,
    pub shell_kind: Option<&'a str>,
    pub is_ssh: bool,
    pub broadcasting: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitPaneChromeOut {
    pub inner_rect: Rect,
    pub clicked_focus: bool,
    pub toggle_zoom: bool,
    pub close: bool,
}

/// Renders a rounded Waveterminal-style card frame + header (`title`, Maximize/Restore, Close `×`)
/// around a split pane and returns the inset content rect + any header action.
pub fn show_split_pane_chrome(
    ui: &mut egui::Ui,
    p: &UiPalette,
    atlas: &IconAtlas,
    spec: SplitPaneChromeSpec<'_>,
) -> SplitPaneChromeOut {
    let margin_x = (spec.rect.width() * 0.08).min(1.5);
    let margin_y = (spec.rect.height() * 0.08).min(1.5);
    let card_rect = spec.rect.shrink2(Vec2::new(margin_x, margin_y));
    let hdr_h = 26.0_f32.min((card_rect.height() * 0.4).max(16.0));
    let radius = CornerRadius::same(5);
    let border_col = if spec.broadcasting {
        p.warn32()
    } else if spec.is_active {
        // Just enough to tell which pane has the keyboard.
        UiPalette::mix(p.line, p.acc, 0.55)
    } else {
        p.line32()
    };
    let border_w = 1.0_f32;

    ui.painter().rect_filled(card_rect, radius, p.bg32());

    let hdr_rect = Rect::from_min_max(
        card_rect.min,
        Pos2::new(
            card_rect.right(),
            (card_rect.top() + hdr_h).min(card_rect.bottom()),
        ),
    );
    let hdr_radius = CornerRadius {
        nw: 5,
        ne: 5,
        sw: 0,
        se: 0,
    };
    ui.painter().rect_filled(hdr_rect, hdr_radius, p.bg32());
    design_system::hairline_h(ui.painter(), hdr_rect, hdr_rect.bottom(), p);

    let inner_bottom = (card_rect.bottom() - 1.5).max(hdr_rect.bottom() + 1.0);
    let mut out = SplitPaneChromeOut {
        inner_rect: Rect::from_min_max(
            Pos2::new(
                (card_rect.left() + 1.5).min(card_rect.right()),
                hdr_rect.bottom().min(inner_bottom),
            ),
            Pos2::new(
                (card_rect.right() - 1.5).max(card_rect.left()),
                inner_bottom,
            ),
        ),
        clicked_focus: false,
        toggle_zoom: false,
        close: false,
    };

    // Header right buttons: [Maximize/Restore] [Close ×]
    let close_r = Rect::from_center_size(
        Pos2::new(hdr_rect.right() - 14.0, hdr_rect.center().y),
        Vec2::splat(19.0),
    );
    let zoom_r = Rect::from_center_size(
        Pos2::new(close_r.left() - 13.0, hdr_rect.center().y),
        Vec2::splat(19.0),
    );
    let hdr_drag_r = Rect::from_min_max(
        hdr_rect.min,
        Pos2::new(
            (zoom_r.left() - 6.0).max(hdr_rect.left() + 10.0),
            hdr_rect.bottom(),
        ),
    );

    let close_resp = ui
        .interact(
            close_r,
            ui.id().with(("split_pane_close", spec.pane_id)),
            Sense::click(),
        )
        .on_hover_text("Close pane (Ctrl+Shift+W)");
    let zoom_resp = ui
        .interact(
            zoom_r,
            ui.id().with(("split_pane_zoom", spec.pane_id)),
            Sense::click(),
        )
        .on_hover_text(if spec.is_zoomed {
            "Restore split panes"
        } else {
            "Maximize pane"
        });
    let hdr_resp = ui.interact(
        hdr_drag_r,
        ui.id().with(("split_pane_hdr", spec.pane_id)),
        Sense::click(),
    );
    if hdr_resp.clicked() {
        out.clicked_focus = true;
    }

    // Left badge + pane title + active indicator dot
    let badge_r = Rect::from_center_size(
        Pos2::new(hdr_rect.left() + 15.0, hdr_rect.center().y),
        Vec2::splat(13.0),
    );
    icons::draw_agent_badge(
        ui.painter(),
        badge_r,
        atlas,
        spec.active_agent,
        spec.shell_kind,
        spec.is_ssh,
        p,
    );
    let title_clip = Rect::from_min_max(
        Pos2::new(badge_r.right() + 6.0, hdr_rect.top()),
        Pos2::new(hdr_drag_r.right() - 4.0, hdr_rect.bottom()),
    );
    ui.painter().with_clip_rect(title_clip).text(
        Pos2::new(title_clip.left(), hdr_rect.center().y),
        egui::Align2::LEFT_CENTER,
        spec.title,
        if spec.is_active {
            theme_sync::font_bold(11.5)
        } else {
            egui::FontId::proportional(11.5)
        },
        if spec.is_active { p.fg32() } else { p.mute32() },
    );

    // Paint Maximize / Minimize arrow icon
    if spec.is_zoomed {
        ui.painter().rect_filled(
            zoom_r,
            CornerRadius::same(4),
            Color32::from_rgba_unmultiplied(p.acc.r, p.acc.g, p.acc.b, 38),
        );
    } else if zoom_resp.hovered() {
        ui.painter()
            .rect_filled(zoom_r, CornerRadius::same(4), p.bg3_32());
    }
    let zcol = if spec.is_zoomed {
        p.acc32()
    } else if zoom_resp.hovered() {
        p.fg32()
    } else {
        p.mute32()
    };
    let z_tex = if spec.is_zoomed {
        &atlas.pane_min
    } else {
        &atlas.pane_max
    };
    icons::draw_tex_icon(
        ui.painter(),
        Rect::from_center_size(zoom_r.center(), Vec2::splat(13.0)),
        z_tex,
        zcol,
    );
    if zoom_resp.clicked() {
        out.toggle_zoom = true;
    }

    // Paint Close × glyph
    if close_resp.hovered() {
        ui.painter().rect_filled(
            close_r,
            CornerRadius::same(4),
            Color32::from_rgb(0xc4, 0x2b, 0x1c),
        );
    }
    let cc = close_r.center();
    let xcol = if close_resp.hovered() {
        Color32::WHITE
    } else {
        p.mute32()
    };
    let arm = 3.8_f32;
    let xst = Stroke::new(1.5_f32, xcol);
    ui.painter().line_segment(
        [
            Pos2::new(cc.x - arm, cc.y - arm),
            Pos2::new(cc.x + arm, cc.y + arm),
        ],
        xst,
    );
    ui.painter().line_segment(
        [
            Pos2::new(cc.x + arm, cc.y - arm),
            Pos2::new(cc.x - arm, cc.y + arm),
        ],
        xst,
    );
    if close_resp.clicked() {
        out.close = true;
    }

    // Paint rounded border on top so corners look crisp cleanly around header & canvas
    ui.painter().rect_stroke(
        card_rect,
        radius,
        Stroke::new(border_w, border_col),
        egui::StrokeKind::Inside,
    );

    out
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
                if let Some(keys) = &model.pending_keys {
                    ui.add_space(8.0);
                    ui.label(RichText::new(keys).monospace().size(11.5).color(p.warn32()));
                }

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

/// Renders the Keyboard Shortcuts reference modal.
pub fn show_help_modal(ctx: &egui::Context, p: &UiPalette, map: &Keymap, help_open: &mut bool) {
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
    let help_h = (sr.height() - 36.0).clamp(260.0, 400.0);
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
            let rows = ACTIONS
                .iter()
                .filter(|a| !matches!(a.0, AppAction::OpenShellProfile(2..)))
                .filter_map(|(action, _, desc, _)| {
                    let keys: Vec<_> = map.of(*action).map(|s| sequence_label(s)).collect();
                    (!keys.is_empty()).then(|| (keys.join(" / "), *desc))
                });
            egui::ScrollArea::vertical()
                .max_height(help_h - 100.0)
                .show(ui, |ui| {
                    for (keys, desc) in rows {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(keys).monospace().size(12.0).color(p.acc32()));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(desc).size(12.5).color(p.fg32()));
                            });
                        });
                        ui.add_space(4.0);
                    }
                });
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

    let minimized = ui.ctx().input(|i| i.viewport().minimized == Some(true));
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
            if !minimized {
                ui.ctx().request_repaint_after(Duration::from_millis(90));
            }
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

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PaneFindBarOut {
    pub query_changed: bool,
    pub prev_match: bool,
    pub next_match: bool,
    pub close: bool,
    pub has_focus: bool,
}

/// Renders the thick rounded floating find bar at the top-right inside a pane's stage rect.
pub fn show_pane_find_bar(
    ctx: &egui::Context,
    p: &UiPalette,
    pane_rect: Rect,
    query: &mut String,
    focus_input: &mut bool,
    match_idx: usize,
    total_matches: usize,
) -> PaneFindBarOut {
    let mut out = PaneFindBarOut::default();
    let bar_w = (pane_rect.width() - 28.0).clamp(180.0, 340.0);
    let pos = Pos2::new(
        (pane_rect.right() - bar_w - 14.0).max(pane_rect.left() + 8.0),
        pane_rect.top() + 10.0,
    );
    let fill = if p.is_dark {
        Color32::from_rgb(0x1B, 0x1D, 0x22)
    } else {
        p.bg2_32()
    };
    let border = if p.is_dark {
        Color32::from_rgb(0x36, 0x3A, 0x44)
    } else {
        p.line32()
    };

    egui::Area::new(egui::Id::new("oxidite-pane-find-bar"))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            Frame::new()
                .fill(fill)
                .stroke(Stroke::new(1.0_f32, border))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(12, 6))
                .shadow(egui::Shadow {
                    offset: [0, 3],
                    blur: 10,
                    spread: 0,
                    color: Color32::from_black_alpha(110),
                })
                .show(ui, |ui| {
                    ui.set_width(bar_w - 24.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let controls_w = if query.is_empty() { 76.0 } else { 114.0 };
                        let edit_w = (ui.available_width() - controls_w).max(84.0);
                        let find_id = egui::Id::new("oxidite-pane-find-input");
                        let was_focused = ui.ctx().memory(|m| m.focused() == Some(find_id));
                        let mut key_prev = false;
                        let mut key_next = false;
                        let mut key_close = false;
                        if was_focused {
                            ui.input_mut(|i| {
                                if i.consume_key(egui::Modifiers::NONE, Key::Escape) {
                                    key_close = true;
                                } else if i.consume_key(egui::Modifiers::SHIFT, Key::Enter) {
                                    key_prev = true;
                                } else if i.consume_key(egui::Modifiers::NONE, Key::Enter) {
                                    key_next = true;
                                }
                            });
                        }
                        let edit = ui.add(
                            TextEdit::singleline(query)
                                .id(find_id)
                                .desired_width(edit_w)
                                .frame(false)
                                .font(egui::FontId::proportional(13.0))
                                .hint_text("Find..."),
                        );
                        if *focus_input || key_prev || key_next {
                            edit.request_focus();
                            *focus_input = false;
                        }
                        out.has_focus = edit.has_focus();
                        out.query_changed = edit.changed();
                        if key_close {
                            out.close = true;
                        }
                        if key_prev {
                            out.prev_match = true;
                        }
                        if key_next {
                            out.next_match = true;
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            if icons::icon_button(
                                ui,
                                IconName::Close,
                                Vec2::splat(24.0),
                                13.5,
                                false,
                                p,
                                "Close find (Escape)",
                            )
                            .clicked()
                            {
                                out.close = true;
                            }
                            if icons::icon_button(
                                ui,
                                IconName::ChevronDown,
                                Vec2::splat(24.0),
                                13.5,
                                false,
                                p,
                                "Next match (Enter)",
                            )
                            .clicked()
                            {
                                out.next_match = true;
                            }
                            if icons::icon_button(
                                ui,
                                IconName::ChevronUp,
                                Vec2::splat(24.0),
                                13.5,
                                false,
                                p,
                                "Previous match (Shift+Enter)",
                            )
                            .clicked()
                            {
                                out.prev_match = true;
                            }
                            if !query.is_empty() {
                                let summary = if total_matches == 0 {
                                    "0".to_string()
                                } else {
                                    format!("{}/{}", match_idx + 1, total_matches)
                                };
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(summary)
                                        .monospace()
                                        .size(11.0)
                                        .color(p.mute32()),
                                );
                            }
                        });
                    });
                });
        });

    out
}
