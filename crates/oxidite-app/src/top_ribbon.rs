//! Standalone top ribbon bar (rail controls, flush sidebar toggle, scrollable tabs, actions, OS caption controls).

use crate::core_state::TabMeta;
use crate::design_system::{self, DesignTokens};
use crate::file_editor::Tool;
use crate::i18n::tr;
use crate::icons::{self, IconAtlas, IconName};
use crate::settings_view::SettingsSection;
use crate::smart_tabs::{self, TabCommand};
use crate::theme_sync;
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Rect, ScrollArea, Sense,
    Stroke, Vec2,
};
use oxidite_client::{LinkState, ShellProfileInfo};

pub struct TabChipModel<'a> {
    pub title: &'a str,
    pub link: LinkState,
    pub is_active: bool,
    pub active_agent: Option<&'a str>,
    pub shell_kind: Option<&'a str>,
    pub is_ssh: bool,
    pub alert: Option<TabAlert>,
    pub progress: Option<oxidite_vt::terminal::Progress>,
    pub meta: TabMeta,
    /// Shown read-only in the context menu.
    pub process: String,
}

/// Something happened in a tab that is not on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TabAlert {
    Output,
    Bell,
    /// A command or session finished.
    Done,
}

pub struct TopRibbonModel<'a> {
    pub show_sidebar: bool,
    pub focus_mode: bool,
    pub settings_open: bool,
    pub settings_section: SettingsSection,
    pub new_modal_open: bool,
    pub always_show_tabs: bool,
    pub tab_side: TabSide,
    pub tabs: &'a [TabChipModel<'a>],
    pub shell_profiles: &'a [ShellProfileInfo],
    pub find_open: bool,
    pub composer_visible: bool,
    pub help_open: bool,
    pub rib_more_open: &'a mut bool,
    pub profile_menu_open: &'a mut bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopRibbonAction {
    OpenSettings(SettingsSection),
    OpenNewSessionModal,
    ToggleSidebar,
    SelectTab(usize),
    CloseTab(usize),
    Tab(usize, TabCommand),
    SpawnLocalTab,
    SpawnShellProfile { id: String, label: String },
    ToggleFocusMode,
    ToggleHelp,
    ToggleComposer,
    SplitHorizontal,
    SplitVertical,
    NativeAttach,
    ToggleFind,
}

/// Renders the `40px` flush top ribbon and returns any triggered user action.
pub fn show_top_ribbon(
    ctx: &egui::Context,
    p: &UiPalette,
    icon_atlas: &IconAtlas,
    model: &mut TopRibbonModel<'_>,
) -> Option<TopRibbonAction> {
    let mut action = None;
    let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    egui::TopBottomPanel::top("oxidite-top-ribbon")
        .exact_height(DesignTokens::TOP_RIBBON_H)
        .frame(
            Frame::new()
                .fill(p.bg2_32())
                .inner_margin(Margin::ZERO)
                .stroke(Stroke::NONE),
        )
        .show(ctx, |ui| {
            let tb_r = ui.max_rect();
            ui.painter().rect_filled(tb_r, 0, p.bg2_32());
            design_system::hairline_h(ui.painter(), tb_r, tb_r.bottom(), p);

            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;

                if cfg!(target_os = "macos") {
                    draw_macos_traffic_lights(ui, ctx, p, is_max);
                }

                // #sb sidebar toggle compartment at the very left of the ribbon (fills full cell between hairlines on hover)
                let sb_w = DesignTokens::SB_TOGGLE_W + 6.0;
                let (sb_cell, sb_resp) = ui.allocate_exact_size(
                    Vec2::new(sb_w, DesignTokens::TOP_RIBBON_H),
                    Sense::click(),
                );
                let sb_sep_x = sb_cell.right();
                let sb_fill_r = Rect::from_min_max(
                    Pos2::new(sb_cell.left() + 0.5, tb_r.top()),
                    Pos2::new(sb_sep_x - 0.5, tb_r.bottom() - 0.5),
                );
                if sb_resp.hovered() || sb_resp.has_focus() {
                    ui.painter()
                        .rect_filled(sb_fill_r, CornerRadius::ZERO, p.bg3_32());
                }
                design_system::hairline_v(ui.painter(), sb_sep_x, tb_r.top(), tb_r.bottom(), p);
                icons::draw_icon(
                    ui.painter(),
                    Rect::from_center_size(sb_cell.center(), Vec2::splat(16.0)),
                    IconName::SidebarLeft,
                    if sb_resp.hovered() || (model.show_sidebar && !model.focus_mode) {
                        p.fg32()
                    } else {
                        p.mute32()
                    },
                );
                if sb_resp
                    .on_hover_text(tr("Toggle sidebar (Ctrl+Shift+B)"))
                    .clicked()
                {
                    action = Some(TopRibbonAction::ToggleSidebar);
                }

                // Reserve right-hand OS caption controls (Windows/Linux)
                let win_ctrl_w = if cfg!(target_os = "macos") {
                    0.0
                } else if cfg!(target_os = "linux") {
                    102.0
                } else {
                    120.0
                };
                let tab_area_left = sb_sep_x + 1.0;
                let tab_area_right = (tb_r.right() - win_ctrl_w).max(tab_area_left + 80.0);
                let rest_rect = Rect::from_min_max(
                    Pos2::new(tab_area_left, tb_r.top()),
                    Pos2::new(tab_area_right, tb_r.bottom()),
                );
                if let Some(tab_act) = show_tabbar_contents(ui, rest_rect, p, icon_atlas, model) {
                    action = Some(tab_act);
                }

                if !cfg!(target_os = "macos") {
                    let win_rect =
                        Rect::from_min_max(Pos2::new(tab_area_right, tb_r.top()), tb_r.max);
                    draw_right_window_controls(ui, ctx, win_rect, p, is_max);
                }
            });
        });
    action
}

/// A bar along the tab's top edge; the bottom edge is reserved for the active tab.
fn draw_tab_progress(
    painter: &egui::Painter,
    tab: Rect,
    progress: oxidite_vt::terminal::Progress,
    p: &UiPalette,
) {
    use oxidite_vt::terminal::ProgressKind;
    let (color, fraction) = match progress.kind {
        ProgressKind::Normal => (p.acc2_32(), f32::from(progress.percent) / 100.0),
        ProgressKind::Error => (p.delbar32(), f32::from(progress.percent.max(5)) / 100.0),
        ProgressKind::Paused => (p.warn32(), f32::from(progress.percent) / 100.0),
        ProgressKind::Indeterminate => (p.acc2_32().gamma_multiply(0.55), 1.0),
    };
    painter.rect_filled(
        Rect::from_min_size(tab.min, Vec2::new(tab.width() * fraction, 3.0)),
        0,
        color,
    );
}

/// Paints one tab in `t_rect` and returns what was done to it.
fn draw_tab(
    ui: &mut egui::Ui,
    t_rect: Rect,
    idx: usize,
    tab: &TabChipModel<'_>,
    p: &UiPalette,
    icon_atlas: &IconAtlas,
) -> Option<TopRibbonAction> {
    let mut command = None;
    let bar_col = match tab.link {
        LinkState::Connected => p.acc32(),
        LinkState::Retrying { .. } | LinkState::Connecting => p.warn32(),
        LinkState::AuthRequired | LinkState::Closed => p.delbar32(),
    };
    let body_r = Rect::from_min_max(
        t_rect.min,
        Pos2::new(t_rect.right() - 28.0, t_rect.bottom()),
    );
    let body_resp = ui.interact(body_r, ui.id().with(("tab_btn", idx)), Sense::click());
    let close_r = Rect::from_center_size(
        Pos2::new(t_rect.right() - 15.0, t_rect.center().y),
        Vec2::splat(22.0),
    );
    let close_resp = ui.interact(close_r, ui.id().with(("tab_close", idx)), Sense::click());

    if tab.is_active {
        ui.painter().rect_filled(t_rect, 0, p.bg32());
        ui.painter().rect_filled(
            Rect::from_min_size(
                Pos2::new(t_rect.left(), t_rect.bottom() - 3.0),
                Vec2::new(t_rect.width(), 3.0),
            ),
            0,
            bar_col,
        );
    } else if body_resp.hovered() || close_resp.hovered() {
        ui.painter().rect_filled(t_rect, 0, p.bg3_32());
    }
    body_resp.context_menu(|ui| {
        command = smart_tabs::context_menu(ui, p, &tab.meta, &tab.process);
    });
    if let Some(color) = smart_tabs::accent(tab.meta.color) {
        ui.painter().rect_filled(
            Rect::from_min_size(t_rect.min, Vec2::new(3.0, t_rect.height())),
            0,
            color,
        );
    }
    design_system::hairline_v(
        ui.painter(),
        t_rect.right(),
        t_rect.top(),
        t_rect.bottom(),
        p,
    );

    let badge_r = Rect::from_center_size(
        Pos2::new(t_rect.left() + 18.0, t_rect.center().y),
        Vec2::splat(16.0),
    );
    if let Some(tool) = Tool::from_process(&tab.process) {
        icons::draw_tex_icon(ui.painter(), badge_r, tool.logo(icon_atlas), Color32::WHITE);
    } else {
        icons::draw_agent_badge(
            ui.painter(),
            badge_r,
            icon_atlas,
            tab.active_agent,
            tab.shell_kind,
            tab.is_ssh,
            p,
        );
    }

    if let Some(alert) = tab.alert {
        ui.painter().circle_filled(
            Pos2::new(close_r.left() - 5.0, t_rect.center().y),
            3.0,
            match alert {
                TabAlert::Bell => p.warn32(),
                TabAlert::Output => p.acc2_32(),
                TabAlert::Done => p.addbar32(),
            },
        );
    }
    if let Some(progress) = tab.progress {
        draw_tab_progress(ui.painter(), t_rect, progress, p);
    }

    let txt_r = Rect::from_min_max(
        Pos2::new(badge_r.right() + 6.0, t_rect.top()),
        Pos2::new(
            close_r.left() - if tab.alert.is_some() { 12.0 } else { 4.0 },
            t_rect.bottom(),
        ),
    );
    let tab_font = if tab.is_active {
        theme_sync::font_bold(13.0)
    } else {
        egui::FontId::proportional(13.0)
    };
    let shown_title = fit_text_width(ui, tab.title, &tab_font, txt_r.width());
    ui.painter().with_clip_rect(txt_r).text(
        Pos2::new(txt_r.left(), t_rect.center().y),
        egui::Align2::LEFT_CENTER,
        shown_title,
        tab_font,
        if tab.is_active { p.fg32() } else { p.mute32() },
    );

    if close_resp.hovered() {
        ui.painter()
            .rect_filled(close_r, CornerRadius::same(5), p.bg3_32());
    }
    let fg = p.fg32();
    let close_col = if close_resp.hovered() {
        fg
    } else if tab.is_active {
        Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 215)
    } else {
        Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 145)
    };
    let cc = close_r.center();
    let arm = 4.2_f32;
    let stroke_w = if close_resp.hovered() {
        1.9_f32
    } else {
        1.65_f32
    };
    ui.painter().line_segment(
        [
            Pos2::new(cc.x - arm, cc.y - arm),
            Pos2::new(cc.x + arm, cc.y + arm),
        ],
        Stroke::new(stroke_w, close_col),
    );
    ui.painter().line_segment(
        [
            Pos2::new(cc.x + arm, cc.y - arm),
            Pos2::new(cc.x - arm, cc.y + arm),
        ],
        Stroke::new(stroke_w, close_col),
    );

    let close = close_resp.clicked();
    if let Some(command) = command {
        Some(TopRibbonAction::Tab(idx, command))
    } else if close {
        Some(TopRibbonAction::CloseTab(idx))
    } else {
        body_resp
            .clicked()
            .then_some(TopRibbonAction::SelectTab(idx))
    }
}

/// Where the tabs are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TabSide {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
}

impl TabSide {
    pub const ALL: [(Self, &'static str, &'static str); 4] = [
        (Self::Top, "top", "Top"),
        (Self::Bottom, "bottom", "Bottom"),
        (Self::Left, "left", "Left"),
        (Self::Right, "right", "Right"),
    ];

    /// Unknown values fall back to the top.
    #[must_use]
    pub fn parse(value: &str) -> Self {
        Self::ALL
            .iter()
            .find(|(_, key, _)| *key == value)
            .map_or(Self::Top, |(side, _, _)| *side)
    }
}

const SIDE_TABS_W: f32 = 200.0;

/// The tab strip when it is not in the top ribbon. Call after the ribbon so it takes its edge.
pub fn show_tab_strip(
    ctx: &egui::Context,
    side: TabSide,
    p: &UiPalette,
    icon_atlas: &IconAtlas,
    tabs: &[TabChipModel<'_>],
) -> Option<TopRibbonAction> {
    let frame = Frame::new().fill(p.bg2_32()).inner_margin(Margin::ZERO);
    let tab_h = DesignTokens::TOP_RIBBON_H;
    let mut action = None;
    let mut strip = |ui: &mut egui::Ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let vertical = matches!(side, TabSide::Left | TabSide::Right);
        let size = if vertical {
            Vec2::new(SIDE_TABS_W, tab_h)
        } else {
            let count = tabs.len().max(1) as f32;
            Vec2::new((ui.available_width() / count).clamp(92.0, 195.0), tab_h)
        };
        let mut list = |ui: &mut egui::Ui| {
            for (idx, tab) in tabs.iter().enumerate() {
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                if let Some(done) = draw_tab(ui, rect, idx, tab, p, icon_atlas) {
                    action = Some(done);
                }
            }
        };
        if vertical {
            ScrollArea::vertical().show(ui, |ui| ui.vertical(&mut list));
        } else {
            ScrollArea::horizontal().show(ui, |ui| ui.horizontal(&mut list));
        }
    };
    match side {
        TabSide::Top => {}
        TabSide::Bottom => {
            egui::TopBottomPanel::bottom("oxidite-tabs-bottom")
                .exact_height(tab_h)
                .frame(frame)
                .show(ctx, &mut strip);
        }
        TabSide::Left => {
            egui::SidePanel::left("oxidite-tabs-left")
                .exact_width(SIDE_TABS_W)
                .resizable(false)
                .frame(frame)
                .show(ctx, &mut strip);
        }
        TabSide::Right => {
            egui::SidePanel::right("oxidite-tabs-right")
                .exact_width(SIDE_TABS_W)
                .resizable(false)
                .frame(frame)
                .show(ctx, &mut strip);
        }
    }
    action
}

fn show_tabbar_contents(
    ui: &mut egui::Ui,
    rest_rect: Rect,
    p: &UiPalette,
    icon_atlas: &IconAtlas,
    model: &mut TopRibbonModel<'_>,
) -> Option<TopRibbonAction> {
    let mut action = None;
    let rib_more_id = ui.id().with("rib_more_btn");
    let prof_menu_id = ui.id().with("shell_profile_dropdown");
    let mut rib_more_rect = Rect::NOTHING;
    let mut rib_more_clicked = false;
    let mut prof_btn_rect = Rect::NOTHING;
    let mut prof_btn_clicked = false;
    let compact_rib = rest_rect.width() < 760.0;
    let rib_w = if compact_rib { 234.0_f32 } else { 394.0_f32 };

    ui.scope_builder(egui::UiBuilder::new().max_rect(rest_rect), |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;

            let tabs_w = (rest_rect.width() - rib_w).max(80.0);
            let addtab_reserve = 62.0_f32;
            let tabs_scroll_max = (tabs_w - addtab_reserve).max(20.0);

            ui.allocate_ui_with_layout(
                Vec2::new(tabs_w, DesignTokens::TOP_RIBBON_H),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if model.tab_side == TabSide::Top
                        && (model.always_show_tabs || model.tabs.len() > 1)
                    {
                        let mut tab_action = None;
                        let n_tabs = model.tabs.len().max(1) as f32;
                        let tab_w = (tabs_scroll_max / n_tabs).clamp(92.0, 195.0);
                        let total_tabs_w = (tab_w * n_tabs).min(tabs_scroll_max);
                        ui.allocate_ui_with_layout(
                            Vec2::new(total_tabs_w, DesignTokens::TOP_RIBBON_H),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                                ScrollArea::horizontal()
                                    .id_salt("oxidite-tabs-scroll")
                                    .scroll_bar_visibility(
                                        egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                    )
                                    .show(ui, |ui| {
                                        ui.horizontal_centered(|ui| {
                                            ui.spacing_mut().item_spacing.x = 0.0;
                                            for (idx, tab) in model.tabs.iter().enumerate() {
                                                let (t_rect, _) = ui.allocate_exact_size(
                                                    Vec2::new(tab_w, DesignTokens::TOP_RIBBON_H),
                                                    Sense::hover(),
                                                );
                                                if let Some(done) =
                                                    draw_tab(ui, t_rect, idx, tab, p, icon_atlas)
                                                {
                                                    tab_action = Some(done);
                                                }
                                            }
                                        });
                                    });
                            },
                        );
                        if tab_action.is_some() {
                            action = tab_action;
                        }
                    }

                    // '+' addtab button (.addtab) + chevron profile selector beside it
                    ui.add_space(5.0);
                    if icons::bordered_plus_button(
                        ui,
                        icons::BoxedPlusStyle {
                            size: Vec2::splat(28.0),
                            fill: p.bg2_32(),
                            border: p.line32(),
                            pressed: false,
                        },
                        p,
                        tr("New quick shell tab (Ctrl+Shift+T)"),
                    )
                    .clicked()
                    {
                        action = Some(TopRibbonAction::SpawnLocalTab);
                    }
                    ui.add_space(2.0);
                    let prof_resp = icons::icon_button(
                        ui,
                        IconName::ChevronDown,
                        Vec2::new(22.0, 28.0),
                        12.0,
                        *model.profile_menu_open,
                        p,
                        tr("Open shell profile (Ctrl+Alt+1..9) or Agent"),
                    );
                    prof_btn_rect = prof_resp.rect;
                    if prof_resp.clicked() {
                        prof_btn_clicked = true;
                        *model.profile_menu_open = !*model.profile_menu_open;
                    }

                    // Remaining empty space inside tabs_w is draggable titlebar area
                    let drag_w = ui.available_width();
                    if drag_w > 4.0 {
                        let is_max = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
                        let (_, drag_r) = ui.allocate_exact_size(
                            Vec2::new(drag_w, DesignTokens::TOP_RIBBON_H),
                            Sense::click_and_drag(),
                        );
                        if drag_r.drag_started() {
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                        }
                        if drag_r.double_clicked() {
                            ui.ctx()
                                .send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                        }
                    }
                },
            );

            // Right .rib cluster (Settings fills its full compartment right up to OS caption separator)
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;

                if rib_compartment_btn(
                    ui,
                    IconName::Settings,
                    16.0,
                    38.0,
                    model.settings_open && model.settings_section == SettingsSection::Appearance,
                    p,
                    tr("Settings (Ctrl+,)"),
                )
                .clicked()
                {
                    action = Some(TopRibbonAction::OpenSettings(SettingsSection::Appearance));
                }

                draw_rib_sep(ui, p);

                if rib_compartment_btn(
                    ui,
                    IconName::Expand,
                    15.0,
                    36.0,
                    model.focus_mode,
                    p,
                    tr("Focus mode (Ctrl+Shift+Z)"),
                )
                .clicked()
                {
                    action = Some(TopRibbonAction::ToggleFocusMode);
                }

                if compact_rib {
                    ui.add_space(4.0);
                    let more_resp = rib_text_btn(
                        ui,
                        p,
                        "•••",
                        *model.rib_more_open,
                        tr("More actions (Find, Attach, Composer, Shortcuts)"),
                    );
                    rib_more_rect = more_resp.rect;
                    if more_resp.clicked() {
                        rib_more_clicked = true;
                        *model.rib_more_open = !*model.rib_more_open;
                    }
                }
            });
        });
    });

    if *model.profile_menu_open && prof_btn_rect != Rect::NOTHING {
        let mut prof_act = None;
        let max_avail_w = (ui.ctx().screen_rect().width() - 24.0).max(284.0);
        let mut measured_w = 284.0_f32;
        for (lbl, sc) in [
            (tr("New Session / Agent / SSH…"), "Alt+Shift+N"),
            (tr("New Default Terminal"), "Ctrl+Shift+T"),
            (tr("Split Terminal Right"), "Ctrl+Shift+D"),
            (tr("Split Terminal Down"), "Ctrl+Shift+E"),
        ] {
            let lw = ui
                .painter()
                .layout_no_wrap(lbl.to_string(), egui::FontId::proportional(12.5), p.fg32())
                .size()
                .x;
            let sw = ui
                .painter()
                .layout_no_wrap(sc.to_string(), egui::FontId::monospace(10.5), p.mute32())
                .size()
                .x;
            measured_w = measured_w.max(lw + sw + 56.0);
        }
        for prof in model.shell_profiles {
            let lw = ui
                .painter()
                .layout_no_wrap(
                    prof.label.clone(),
                    egui::FontId::proportional(12.5),
                    p.fg32(),
                )
                .size()
                .x;
            let sw = prof.shortcut.as_deref().map_or(0.0, |sc| {
                ui.painter()
                    .layout_no_wrap(sc.to_string(), egui::FontId::monospace(10.5), p.mute32())
                    .size()
                    .x
                    + 18.0
            });
            measured_w = measured_w.max(36.0 + lw + sw + 16.0);
        }
        let menu_w = measured_w.clamp(284.0, max_avail_w);
        let close_prof = crate::git_dock::show_shadow_menu(
            ui.ctx(),
            prof_menu_id,
            crate::git_dock::ShadowMenuSpec {
                anchor: Pos2::new(
                    (prof_btn_rect.left() - 28.0)
                        .min(ui.ctx().screen_rect().right() - menu_w - 8.0)
                        .max(8.0),
                    prof_btn_rect.bottom() + 4.0,
                ),
                width: menu_w,
                anchor_bottom: false,
            },
            p,
            |ui| {
                if crate::git_dock::shadow_menu_row(
                    ui,
                    p,
                    tr("New Session / Agent / SSH…"),
                    "Alt+Shift+N",
                    model.new_modal_open,
                ) {
                    prof_act = Some(TopRibbonAction::OpenNewSessionModal);
                }
                if crate::git_dock::shadow_menu_row(
                    ui,
                    p,
                    tr("New Default Terminal"),
                    "Ctrl+Shift+T",
                    false,
                ) {
                    prof_act = Some(TopRibbonAction::SpawnLocalTab);
                }

                if !model.shell_profiles.is_empty() {
                    ui.add_space(4.0);
                    let sep_r = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover())
                        .0;
                    ui.painter()
                        .rect_filled(sep_r, CornerRadius::ZERO, p.line32());
                    ui.add_space(4.0);
                    for prof in model.shell_profiles {
                        let rw = ui.available_width();
                        let (row_r, resp) =
                            ui.allocate_exact_size(Vec2::new(rw, 28.0), Sense::click());
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            ui.painter()
                                .rect_filled(row_r, CornerRadius::same(5), p.bg3_32());
                        }
                        let ico_r = Rect::from_center_size(
                            Pos2::new(row_r.left() + 14.0, row_r.center().y),
                            Vec2::splat(16.0),
                        );
                        icons::draw_agent_badge(
                            ui.painter(),
                            ico_r,
                            icon_atlas,
                            None,
                            Some(prof.kind.as_str()),
                            false,
                            p,
                        );
                        let lbl_col = if resp.hovered() {
                            p.fg32()
                        } else {
                            UiPalette::mix(p.fg, p.mute, 0.15)
                        };
                        let sc_gal = prof.shortcut.as_deref().map(|sc| {
                            ui.painter().layout_no_wrap(
                                sc.to_string(),
                                egui::FontId::monospace(10.5),
                                p.mute32(),
                            )
                        });
                        let sc_reserve = sc_gal.as_ref().map_or(10.0, |g| g.size().x + 20.0);
                        let text_clip = Rect::from_min_max(
                            Pos2::new(ico_r.right() + 9.0, row_r.top()),
                            Pos2::new(
                                (row_r.right() - sc_reserve).max(ico_r.right() + 20.0),
                                row_r.bottom(),
                            ),
                        );
                        let lbl_gal = ui.painter().layout_no_wrap(
                            prof.label.clone(),
                            egui::FontId::proportional(12.5),
                            lbl_col,
                        );
                        ui.painter().with_clip_rect(text_clip).galley(
                            Pos2::new(text_clip.left(), row_r.center().y - lbl_gal.size().y * 0.5),
                            lbl_gal,
                            lbl_col,
                        );
                        if let Some(sc_g) = sc_gal {
                            ui.painter().galley(
                                Pos2::new(
                                    row_r.right() - 8.0 - sc_g.size().x,
                                    row_r.center().y - sc_g.size().y * 0.5,
                                ),
                                sc_g,
                                p.mute32(),
                            );
                        }
                        if resp.clicked() {
                            prof_act = Some(TopRibbonAction::SpawnShellProfile {
                                id: prof.id.clone(),
                                label: prof.label.clone(),
                            });
                        }
                    }
                }

                ui.add_space(4.0);
                let sep_r2 = ui
                    .allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover())
                    .0;
                ui.painter()
                    .rect_filled(sep_r2, CornerRadius::ZERO, p.line32());
                ui.add_space(4.0);
                if crate::git_dock::shadow_menu_row(
                    ui,
                    p,
                    tr("Split Terminal Right"),
                    "Ctrl+Shift+D",
                    false,
                ) {
                    prof_act = Some(TopRibbonAction::SplitHorizontal);
                }
                if crate::git_dock::shadow_menu_row(
                    ui,
                    p,
                    tr("Split Terminal Down"),
                    "Ctrl+Shift+E",
                    false,
                ) {
                    prof_act = Some(TopRibbonAction::SplitVertical);
                }
            },
        );
        if prof_act.is_some() || (close_prof && !prof_btn_clicked) {
            *model.profile_menu_open = false;
        }
        if let Some(act) = prof_act {
            action = Some(act);
        }
    }

    if compact_rib && *model.rib_more_open && rib_more_rect != Rect::NOTHING {
        let mut menu_act = None;
        let menu_w = 244.0_f32;
        let close_menu = crate::git_dock::show_shadow_menu(
            ui.ctx(),
            rib_more_id,
            crate::git_dock::ShadowMenuSpec {
                anchor: Pos2::new(
                    (rib_more_rect.right() - menu_w).max(8.0),
                    rib_more_rect.bottom() + 4.0,
                ),
                width: menu_w,
                anchor_bottom: false,
            },
            p,
            |ui| {
                if crate::git_dock::shadow_menu_row(
                    ui,
                    p,
                    tr("Find in scrollback"),
                    "Ctrl+Shift+F",
                    model.find_open,
                ) {
                    menu_act = Some(TopRibbonAction::ToggleFind);
                }
                if crate::git_dock::shadow_menu_row(
                    ui,
                    p,
                    tr("Attach file or screenshot"),
                    tr("Paste"),
                    false,
                ) {
                    menu_act = Some(TopRibbonAction::NativeAttach);
                }
                if crate::git_dock::shadow_menu_row(
                    ui,
                    p,
                    tr("Terminal / Composer"),
                    "Ctrl+Shift+L",
                    model.composer_visible,
                ) {
                    menu_act = Some(TopRibbonAction::ToggleComposer);
                }
                if crate::git_dock::shadow_menu_row(
                    ui,
                    p,
                    tr("Keyboard shortcuts"),
                    "?",
                    model.help_open,
                ) {
                    menu_act = Some(TopRibbonAction::ToggleHelp);
                }
            },
        );
        if menu_act.is_some() || (close_menu && !rib_more_clicked) {
            *model.rib_more_open = false;
        }
        if let Some(m) = menu_act {
            action = Some(m);
        }
    } else if !compact_rib {
        *model.rib_more_open = false;
    }

    action
}

fn rib_compartment_btn(
    ui: &mut egui::Ui,
    icon_name: IconName,
    icon_px: f32,
    width: f32,
    active: bool,
    p: &UiPalette,
    tooltip: &str,
) -> egui::Response {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(width, DesignTokens::TOP_RIBBON_H), Sense::click());
    let fill_r = Rect::from_min_max(
        Pos2::new(rect.left(), rect.top()),
        Pos2::new(rect.right(), rect.bottom() - 1.0),
    );
    if active {
        ui.painter().rect_filled(
            fill_r,
            CornerRadius::ZERO,
            Color32::from_rgba_unmultiplied(p.acc.r, p.acc.g, p.acc.b, 36),
        );
    } else if resp.hovered() || resp.has_focus() {
        ui.painter()
            .rect_filled(fill_r, CornerRadius::ZERO, p.bg3_32());
    }
    let fg = if active {
        p.acc32()
    } else if resp.hovered() {
        p.fg32()
    } else {
        p.mute32()
    };
    icons::draw_icon(
        ui.painter(),
        Rect::from_center_size(rect.center(), Vec2::splat(icon_px)),
        icon_name,
        fg,
    );
    resp.on_hover_text(tooltip)
}

fn rib_text_btn(
    ui: &mut egui::Ui,
    p: &UiPalette,
    label: &str,
    active: bool,
    tooltip: &str,
) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(12.5),
        p.fg32(),
    );
    let w = galley.size().x + 12.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    if active {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(6),
            Color32::from_rgba_unmultiplied(p.acc.r, p.acc.g, p.acc.b, 36),
        );
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), p.bg3_32());
    }
    let col = if active {
        p.acc32()
    } else if resp.hovered() {
        p.fg32()
    } else {
        p.mute32()
    };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(12.5),
        col,
    );
    resp.on_hover_text(tooltip)
}

fn draw_rib_sep(ui: &mut egui::Ui, p: &UiPalette) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(8.0, 18.0), Sense::hover());
    ui.painter().line_segment(
        [
            Pos2::new(r.center().x, r.top() + 1.0),
            Pos2::new(r.center().x, r.bottom() - 1.0),
        ],
        Stroke::new(1.0_f32, p.line32()),
    );
}

fn fit_text_width(ui: &egui::Ui, text: &str, font: &egui::FontId, max_w: f32) -> String {
    if max_w <= 8.0 {
        return String::new();
    }
    let full = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE);
    if full.size().x <= max_w {
        return text.to_owned();
    }
    let mut out = String::new();
    for ch in text.chars() {
        out.push(ch);
        let probe = format!("{out}…");
        let w = ui
            .painter()
            .layout_no_wrap(probe, font.clone(), Color32::WHITE)
            .size()
            .x;
        if w > max_w {
            out.pop();
            break;
        }
    }
    if out.is_empty() {
        "…".to_owned()
    } else {
        format!("{out}…")
    }
}

fn draw_macos_traffic_lights(ui: &mut egui::Ui, ctx: &egui::Context, p: &UiPalette, is_max: bool) {
    let (group_r, _) =
        ui.allocate_exact_size(Vec2::new(68.0, DesignTokens::TOP_RIBBON_H), Sense::hover());
    design_system::hairline_v(
        ui.painter(),
        group_r.right(),
        group_r.top(),
        group_r.bottom(),
        p,
    );
    let specs = [
        (0usize, Color32::from_rgb(0xff, 0x5f, 0x57), "Close"),
        (1usize, Color32::from_rgb(0xfe, 0xbc, 0x2e), "Minimize"),
        (2usize, Color32::from_rgb(0x28, 0xc8, 0x40), "Maximize"),
    ];
    let mut rects = [Rect::NOTHING; 3];
    let mut resps = Vec::with_capacity(3);
    for (i, _, tip) in specs {
        let center = Pos2::new(
            group_r.left() + 16.0 + (i as f32) * 18.0,
            group_r.center().y,
        );
        let r = Rect::from_center_size(center, Vec2::splat(14.0));
        rects[i] = r;
        let resp = ui
            .interact(r, ui.id().with(("mac_win_btn", i)), Sense::click())
            .on_hover_text(tip);
        resps.push(resp);
    }
    let any_hovered = resps.iter().any(|r| r.hovered());
    let sym_col = Color32::from_rgb(0x3a, 0x10, 0x0c);
    for (i, col, _) in specs {
        let c = rects[i].center();
        ui.painter().circle_filled(c, 5.8, col);
        if any_hovered {
            let st = Stroke::new(1.25_f32, sym_col);
            match i {
                0 => {
                    ui.painter().line_segment(
                        [
                            Pos2::new(c.x - 2.6, c.y - 2.6),
                            Pos2::new(c.x + 2.6, c.y + 2.6),
                        ],
                        st,
                    );
                    ui.painter().line_segment(
                        [
                            Pos2::new(c.x + 2.6, c.y - 2.6),
                            Pos2::new(c.x - 2.6, c.y + 2.6),
                        ],
                        st,
                    );
                }
                1 => {
                    ui.painter()
                        .line_segment([Pos2::new(c.x - 3.0, c.y), Pos2::new(c.x + 3.0, c.y)], st);
                }
                _ => {
                    ui.painter().line_segment(
                        [
                            Pos2::new(c.x - 2.4, c.y + 2.4),
                            Pos2::new(c.x + 2.4, c.y - 2.4),
                        ],
                        st,
                    );
                }
            }
        }
    }
    if resps[0].clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    } else if resps[1].clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    } else if resps[2].clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
    }
}

fn draw_right_window_controls(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    win_rect: Rect,
    p: &UiPalette,
    is_max: bool,
) {
    ui.painter().line_segment(
        [
            Pos2::new(win_rect.left(), win_rect.top() + 8.0),
            Pos2::new(win_rect.left(), win_rect.bottom() - 8.0),
        ],
        Stroke::new(1.0_f32, p.line32()),
    );

    ui.scope_builder(egui::UiBuilder::new().max_rect(win_rect), |ui| {
        if cfg!(target_os = "linux") {
            let btn_centers = [
                win_rect.left() + 20.0,
                win_rect.left() + 50.0,
                win_rect.left() + 80.0,
            ];
            let labels = [
                "Minimize",
                if is_max { "Restore" } else { "Maximize" },
                "Close",
            ];
            for (idx, cx) in btn_centers.into_iter().enumerate() {
                let r =
                    Rect::from_center_size(Pos2::new(cx, win_rect.center().y), Vec2::splat(24.0));
                let resp = ui
                    .interact(r, ui.id().with(("lin_win_btn", idx)), Sense::click())
                    .on_hover_text(labels[idx]);
                let bg = if idx == 2 && resp.hovered() {
                    Color32::from_rgb(0xc4, 0x2b, 0x1c)
                } else if resp.hovered() {
                    p.bg3_32()
                } else {
                    Color32::from_rgba_unmultiplied(p.bg3.r, p.bg3.g, p.bg3.b, 180)
                };
                ui.painter().circle_filled(r.center(), 11.0, bg);
                let fg = if idx == 2 && resp.hovered() {
                    Color32::WHITE
                } else if resp.hovered() {
                    p.fg32()
                } else {
                    p.mute32()
                };
                paint_window_glyph(ui.painter(), r.center(), idx, is_max, fg);
                if resp.clicked() {
                    trigger_window_cmd(ctx, idx, is_max);
                }
            }
        } else {
            let bw = (win_rect.width() / 3.0).max(32.0);
            let labels = [
                "Minimize",
                if is_max { "Restore" } else { "Maximize" },
                "Close",
            ];
            for (idx, label) in labels.iter().enumerate() {
                let r = Rect::from_min_size(
                    Pos2::new(win_rect.left() + (idx as f32) * bw, win_rect.top()),
                    Vec2::new(bw, win_rect.height()),
                );
                let resp = ui
                    .interact(r, ui.id().with(("win_cap_btn", idx)), Sense::click())
                    .on_hover_text(*label);
                if idx == 2 && resp.hovered() {
                    ui.painter()
                        .rect_filled(r, 0, Color32::from_rgb(0xc4, 0x2b, 0x1c));
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, 0, p.bg3_32());
                }
                let fg = if idx == 2 && resp.hovered() {
                    Color32::WHITE
                } else if resp.hovered() {
                    p.fg32()
                } else {
                    p.mute32()
                };
                paint_window_glyph(ui.painter(), r.center(), idx, is_max, fg);
                if resp.clicked() {
                    trigger_window_cmd(ctx, idx, is_max);
                }
            }
        }
    });
}

fn trigger_window_cmd(ctx: &egui::Context, idx: usize, is_max: bool) {
    match idx {
        0 => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
        1 => ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max)),
        _ => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
    }
}

fn paint_window_glyph(painter: &egui::Painter, c: Pos2, idx: usize, is_max: bool, fg: Color32) {
    let st = Stroke::new(1.3_f32, fg);
    match idx {
        0 => {
            painter.line_segment([Pos2::new(c.x - 4.5, c.y), Pos2::new(c.x + 4.5, c.y)], st);
        }
        1 => {
            if is_max {
                let front =
                    Rect::from_center_size(Pos2::new(c.x - 1.0, c.y + 1.0), Vec2::splat(7.5));
                let back =
                    Rect::from_center_size(Pos2::new(c.x + 1.5, c.y - 1.5), Vec2::splat(7.5));
                painter.line_segment([back.left_top(), back.right_top()], st);
                painter.line_segment([back.right_top(), back.right_bottom()], st);
                painter.rect_stroke(front, 0, st, egui::StrokeKind::Middle);
            } else {
                painter.rect_stroke(
                    Rect::from_center_size(c, Vec2::splat(8.5)),
                    0,
                    st,
                    egui::StrokeKind::Middle,
                );
            }
        }
        _ => {
            painter.line_segment(
                [
                    Pos2::new(c.x - 4.2, c.y - 4.2),
                    Pos2::new(c.x + 4.2, c.y + 4.2),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + 4.2, c.y - 4.2),
                    Pos2::new(c.x - 4.2, c.y + 4.2),
                ],
                st,
            );
        }
    }
}
