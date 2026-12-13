//! Full-width search palette (Ctrl+K / click on the top-bar search cell).
//!
//! Results span pages, quick actions, sessions, devices, cluster nodes and diagnostic checks.
//! Picking a result navigates to the owning page; entity results also pre-filter that page's
//! table to the picked item so it is the row you land on.

use super::*;

const DEBOUNCE: Duration = Duration::from_millis(220);
const GROUP_LIMIT: usize = 6;

#[derive(Default)]
pub(super) struct PaletteResults {
    pub sessions: Vec<SessionRecord>,
    pub devices: Vec<DeviceRecord>,
    pub nodes: Vec<NodeRecord>,
}

#[derive(Clone, Copy)]
pub(super) enum Quick {
    LaunchTerminal,
    PairDevice,
    EnablePhone,
}

#[derive(Clone)]
pub(super) enum Target {
    Tab(ActiveTab),
    Phone,
    Prereqs,
    Quick(Quick),
    /// Open `tab` filtered to this search term.
    Entity(ActiveTab, String),
}

#[derive(Clone)]
pub(super) struct Item {
    group: &'static str,
    tag: &'static str,
    icon: Icon,
    title: String,
    sub: String,
    target: Target,
}

fn contains(hay: &str, needle: &str) -> bool {
    hay.to_lowercase().contains(needle)
}

impl ConsoleApp {
    pub(super) fn open_palette(&mut self) {
        self.palette_open = true;
        self.palette_focus = true;
        self.palette_query.clear();
        self.palette_sel = 0;
        self.palette_results = PaletteResults::default();
        self.palette_results_for = None;
        self.palette_dirty_at = None;
    }

    pub(super) fn close_palette(&mut self) {
        self.palette_open = false;
        self.palette_dirty_at = None;
    }

    /// Debounced server-side lookup so results cover more than the page currently loaded.
    pub(super) fn tick_palette(&mut self) {
        let Some(at) = self.palette_dirty_at else {
            return;
        };
        if !self.palette_open {
            self.palette_dirty_at = None;
            return;
        }
        if at.elapsed() < DEBOUNCE {
            return;
        }
        self.palette_dirty_at = None;
        let q = self.palette_query.trim().to_string();
        if q.is_empty() || !self.gateway_running {
            return;
        }
        let gw = self.gateway_url.clone();
        let tok = self.state.current_token();
        self.spawn_bg(move |tx| {
            let sessions =
                api_client::fetch_sessions(&gw, tok.as_deref(), GROUP_LIMIT, 0, None, &q)
                    .map(|e| e.items)
                    .unwrap_or_default();
            let devices = api_client::fetch_devices(&gw, tok.as_deref(), GROUP_LIMIT, 0, false, &q)
                .map(|e| e.items)
                .unwrap_or_default();
            let nodes = api_client::fetch_nodes(&gw, tok.as_deref(), GROUP_LIMIT, 0, false, &q)
                .map(|e| e.items)
                .unwrap_or_default();
            let _ = tx.send(BgEvent::PaletteResults {
                query: q,
                sessions,
                devices,
                nodes,
            });
        });
    }

    fn palette_items(&self) -> Vec<Item> {
        let q = self.palette_query.trim().to_lowercase();
        let mut out = Vec::new();

        let pages: [(&str, &str, Icon, Target); 7] = [
            (
                "Overview",
                "Gateway, sessions and device summary",
                Icon::Grid,
                Target::Tab(ActiveTab::Overview),
            ),
            (
                "Sessions",
                "Running and detached terminals",
                Icon::Terminal,
                Target::Tab(ActiveTab::Sessions),
            ),
            (
                "Devices",
                "Paired phones and laptops",
                Icon::Devices,
                Target::Tab(ActiveTab::Devices),
            ),
            (
                "Cluster Nodes",
                "Gateway nodes and their health",
                Icon::Nodes,
                Target::Tab(ActiveTab::Nodes),
            ),
            (
                "Diagnostics",
                "Checks and one-click fixes",
                Icon::Pulse,
                Target::Tab(ActiveTab::Diagnostics),
            ),
            (
                "Tailscale Serve",
                "Private HTTPS access for your phone",
                Icon::Globe,
                Target::Phone,
            ),
            (
                "Prerequisites",
                "Tailscale, tmux and other tools",
                Icon::Checklist,
                Target::Prereqs,
            ),
        ];
        for (title, sub, icon, target) in pages {
            if q.is_empty() || contains(title, &q) || contains(sub, &q) {
                out.push(Item {
                    group: "PAGES",
                    tag: "Page",
                    icon,
                    title: title.into(),
                    sub: sub.into(),
                    target,
                });
            }
        }

        let quick: [(&str, &str, Icon, Quick); 3] = [
            (
                "Launch Terminal",
                "Open the web terminal in your browser",
                Icon::Plus,
                Quick::LaunchTerminal,
            ),
            (
                "Pair New Device (QR)",
                "Single-use 10-minute pairing code",
                Icon::Plus,
                Quick::PairDevice,
            ),
            (
                "Enable Phone (QR)",
                "Private Tailscale access wizard",
                Icon::Phone,
                Quick::EnablePhone,
            ),
        ];
        for (title, sub, icon, action) in quick {
            if q.is_empty() || contains(title, &q) || contains(sub, &q) {
                out.push(Item {
                    group: "ACTIONS",
                    tag: "Action",
                    icon,
                    title: title.into(),
                    sub: sub.into(),
                    target: Target::Quick(action),
                });
            }
        }

        if q.is_empty() {
            return out;
        }

        // Prefer the server's answer for this exact query; until it lands, filter what is loaded.
        let fresh = self.palette_results_for.as_deref() == Some(self.palette_query.trim());
        let sessions: Vec<&SessionRecord> = if fresh {
            self.palette_results.sessions.iter().collect()
        } else {
            self.sessions
                .iter()
                .filter(|s| {
                    contains(&s.id, &q)
                        || contains(&s.display_name(), &q)
                        || s.cwd.as_deref().is_some_and(|v| contains(v, &q))
                        || s.workspace.as_deref().is_some_and(|v| contains(v, &q))
                        || s.agent_label.as_deref().is_some_and(|v| contains(v, &q))
                })
                .collect()
        };
        for s in sessions.into_iter().take(GROUP_LIMIT) {
            let sub = s
                .cwd
                .as_deref()
                .filter(|c| !c.trim().is_empty())
                .or(s.workspace.as_deref().filter(|w| !w.trim().is_empty()))
                .unwrap_or(&s.id);
            out.push(Item {
                group: "SESSIONS",
                tag: "Session",
                icon: Icon::Terminal,
                title: s.display_name(),
                sub: sub.to_string(),
                target: Target::Entity(ActiveTab::Sessions, s.id.clone()),
            });
        }

        let devices: Vec<&DeviceRecord> = if fresh {
            self.palette_results.devices.iter().collect()
        } else {
            self.devices
                .iter()
                .filter(|d| {
                    contains(&d.label, &q) || contains(&d.device_id, &q) || contains(&d.user_id, &q)
                })
                .collect()
        };
        for d in devices.into_iter().take(GROUP_LIMIT) {
            let short: String = d.device_id.chars().take(12).collect();
            out.push(Item {
                group: "DEVICES",
                tag: if d.revoked { "Revoked" } else { "Device" },
                icon: Icon::Devices,
                title: d.label.clone(),
                sub: format!("{short}… · {}", d.user_id),
                target: Target::Entity(ActiveTab::Devices, d.label.clone()),
            });
        }

        let nodes: Vec<&NodeRecord> = if fresh {
            self.palette_results.nodes.iter().collect()
        } else {
            self.nodes
                .iter()
                .filter(|n| contains(&n.node_id, &q) || contains(&n.peer_url, &q))
                .collect()
        };
        for n in nodes.into_iter().take(GROUP_LIMIT) {
            out.push(Item {
                group: "CLUSTER NODES",
                tag: if n.healthy { "Healthy" } else { "Unreachable" },
                icon: Icon::Nodes,
                title: n.node_id.clone(),
                sub: n.peer_url.clone(),
                target: Target::Entity(ActiveTab::Nodes, n.node_id.clone()),
            });
        }

        if let Some(rep) = &self.diagnostics {
            for c in rep
                .checks
                .iter()
                .filter(|c| {
                    contains(&c.title, &q)
                        || contains(&c.summary, &q)
                        || contains(&c.detail, &q)
                        || c.fix_label.as_deref().is_some_and(|v| contains(v, &q))
                        || contains("diagnostics", &q)
                })
                .take(GROUP_LIMIT)
            {
                out.push(Item {
                    group: "DIAGNOSTICS",
                    tag: match c.status.as_str() {
                        "ok" => "OK",
                        "warn" => "Warning",
                        _ => "Error",
                    },
                    icon: Icon::Pulse,
                    title: c.title.clone(),
                    sub: c.summary.clone(),
                    target: Target::Tab(ActiveTab::Diagnostics),
                });
            }
        }
        out
    }

    fn activate_palette_item(&mut self, target: Target) {
        self.close_palette();
        match target {
            Target::Tab(t) => {
                self.search_query.clear();
                self.reset_offsets();
                if self.active_tab == t {
                    self.request_refresh();
                } else {
                    self.set_tab(t);
                }
            }
            Target::Phone => self.trigger_open_phone_modal(),
            Target::Prereqs => self.trigger_open_prereqs(),
            Target::Quick(Quick::LaunchTerminal) => self.open_terminal(),
            Target::Quick(Quick::PairDevice) => self.trigger_issue_qr(false),
            Target::Quick(Quick::EnablePhone) => self.trigger_open_phone_modal(),
            Target::Entity(tab, term) => {
                self.search_query = term;
                self.reset_offsets();
                if self.active_tab == tab {
                    self.request_refresh();
                } else {
                    self.set_tab(tab);
                }
            }
        }
    }

    /// Replaces the top-bar cells with the full-width search field.
    pub(super) fn render_palette_bar(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        bar: Rect,
        p: &Palette,
    ) {
        let items = self.palette_items();
        let n = items.len();
        self.palette_sel = self.palette_sel.min(n.saturating_sub(1));
        if n > 0 {
            ctx.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    self.palette_sel = (self.palette_sel + 1) % n;
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    self.palette_sel = (self.palette_sel + n - 1) % n;
                }
            });
        }
        let enter = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        let esc = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));

        let painter = ui.painter().clone();
        let mid = bar.center().y;
        theme::paint_icon(
            &painter,
            Icon::Search,
            Pos2::new(bar.left() + 28.0, mid),
            17.0,
            p.accent_fg,
            1.9,
        );

        // Right-hand "Close search  ESC".
        let close_font = theme::font_bold(12.5);
        let close_w = theme::text_size(ui, "Close search", &close_font).x;
        let kbd_font = theme::font_mono(10.5);
        let kbd_w = theme::text_size(ui, "ESC", &kbd_font).x + 14.0;
        let close = Rect::from_min_max(
            Pos2::new(bar.right() - 16.0 - kbd_w - 8.0 - close_w - 22.0, bar.top()),
            Pos2::new(bar.right() - 8.0, bar.bottom()),
        );
        let close_resp = ui.interact(close, ui.id().with("pal_close"), Sense::click());
        let fg = if close_resp.hovered() {
            p.text
        } else {
            p.text_secondary
        };
        theme::paint_icon(
            &painter,
            Icon::Close,
            Pos2::new(close.left() + 7.0, mid),
            12.0,
            fg,
            1.8,
        );
        painter.text(
            Pos2::new(close.left() + 22.0, mid),
            Align2::LEFT_CENTER,
            "Close search",
            close_font,
            fg,
        );
        let kbd = Rect::from_center_size(
            Pos2::new(close.right() - 8.0 - kbd_w / 2.0, mid),
            Vec2::new(kbd_w, 22.0),
        );
        theme::rect_border(&painter, kbd, 3, p.idle_bg, p.border);
        painter.text(
            kbd.center(),
            Align2::CENTER_CENTER,
            "ESC",
            kbd_font,
            p.text_secondary,
        );

        let edit_rect = Rect::from_min_max(
            Pos2::new(bar.left() + 52.0, bar.top() + 8.0),
            Pos2::new(close.left() - 12.0, bar.bottom() - 8.0),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(edit_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        let resp = child.add(
            egui::TextEdit::singleline(&mut self.palette_query)
                .id(egui::Id::new("palette_input"))
                .frame(false)
                .margin(Margin::ZERO)
                .font(theme::font(15.0))
                .hint_text(
                    RichText::new("Search sessions, devices, nodes, diagnostics or pages…")
                        .color(p.text_muted),
                )
                .desired_width(edit_rect.width()),
        );
        if self.palette_focus {
            resp.request_focus();
            self.palette_focus = false;
        }
        if resp.changed() {
            self.palette_sel = 0;
            self.palette_dirty_at = Some(Instant::now());
        }

        if esc
            || close_resp
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
        {
            self.close_palette();
        } else if enter && let Some(item) = items.get(self.palette_sel) {
            let target = item.target.clone();
            self.activate_palette_item(target);
        }
    }

    /// The results dropdown under the search bar, over a dimmed scrim.
    pub(super) fn render_palette_results(&mut self, ctx: &egui::Context, p: &Palette) {
        if !self.palette_open {
            return;
        }
        let items = self.palette_items();
        // The dropdown's Area/ScrollArea size one frame behind its content, and nothing else
        // repaints once an async lookup lands, so settle explicitly when the list changes.
        if self.palette_last_n != items.len() {
            self.palette_last_n = items.len();
            ctx.request_repaint();
        }
        let screen = ctx.screen_rect();
        let top = theme::TOPBAR_H + 1.0;

        let mut close = false;
        egui::Area::new(egui::Id::new("palette_scrim"))
            .order(egui::Order::Middle)
            .fixed_pos(Pos2::new(screen.left(), top))
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(
                    Vec2::new(screen.width(), (screen.height() - top).max(0.0)),
                    Sense::click(),
                );
                let alpha = if ui.visuals().dark_mode { 150 } else { 70 };
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::ZERO,
                    Color32::from_black_alpha(alpha),
                );
                close = resp.clicked();
            });
        if close {
            self.close_palette();
            return;
        }

        let mut picked: Option<Target> = None;
        let mut hover: Option<usize> = None;
        egui::Area::new(egui::Id::new("palette_results"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, top))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.bg_card)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(CornerRadius {
                        nw: 0,
                        ne: 0,
                        sw: 6,
                        se: 6,
                    })
                    .inner_margin(Margin::symmetric(24, 10))
                    .show(ui, |ui| {
                        let inner_w = (screen.width() - 48.0).clamp(300.0, 1040.0);
                        ui.set_width(inner_w);
                        // Explicit height: ScrollArea's own shrink-to-content lags a frame behind
                        // result changes, and nothing repaints once the lookup lands.
                        let groups = items
                            .iter()
                            .enumerate()
                            .filter(|(i, it)| *i == 0 || items[*i - 1].group != it.group)
                            .count();
                        let content_h = if items.is_empty() {
                            96.0
                        } else {
                            groups as f32 * 28.0 + items.len() as f32 * 46.0
                        };
                        let max_h = (screen.height() * 0.6).clamp(200.0, 520.0);
                        let list_h = content_h.min(max_h);
                        ui.allocate_ui(Vec2::new(inner_w, list_h), |ui| {
                        ScrollArea::vertical()
                            .max_height(list_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                                if items.is_empty() {
                                    ui.add_space(18.0);
                                    ui.vertical_centered(|ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "No results for “{}”",
                                                self.palette_query.trim()
                                            ))
                                            .font(theme::font_bold(15.0))
                                            .color(p.text),
                                        );
                                        ui.label(
                                            RichText::new(
                                                "Try a session id, device name, node id or a diagnostic check.",
                                            )
                                            .font(theme::font(13.0))
                                            .color(p.text_muted),
                                        );
                                    });
                                    ui.add_space(18.0);
                                }
                                let mut last_group = "";
                                for (idx, item) in items.iter().enumerate() {
                                    if item.group != last_group {
                                        last_group = item.group;
                                        let (r, _) = ui.allocate_exact_size(
                                            Vec2::new(inner_w, 26.0),
                                            Sense::hover(),
                                        );
                                        ui.painter().text(
                                            Pos2::new(r.left() + 8.0, r.center().y + 4.0),
                                            Align2::LEFT_CENTER,
                                            item.group,
                                            theme::font_mono(10.5),
                                            p.text_muted,
                                        );
                                    }
                                    let selected = idx == self.palette_sel;
                                    let (row, resp) = ui.allocate_exact_size(
                                        Vec2::new(inner_w, 44.0),
                                        Sense::click(),
                                    );
                                    if resp.hovered() {
                                        hover = Some(idx);
                                    }
                                    let painter = ui.painter();
                                    if selected {
                                        painter.rect_filled(
                                            row,
                                            CornerRadius::same(theme::RADIUS),
                                            p.accent_tint,
                                        );
                                    }
                                    let icon_box = Rect::from_center_size(
                                        Pos2::new(row.left() + 24.0, row.center().y),
                                        Vec2::splat(28.0),
                                    );
                                    theme::rect_border(
                                        painter,
                                        icon_box,
                                        theme::RADIUS,
                                        p.bg_btn,
                                        if selected { p.accent_fg } else { p.border },
                                    );
                                    theme::paint_icon(
                                        painter,
                                        item.icon,
                                        icon_box.center(),
                                        15.0,
                                        if selected { p.accent_fg } else { p.text_secondary },
                                        1.7,
                                    );
                                    let tag_font = theme::font(11.5);
                                    let tag_w = theme::text_size(ui, item.tag, &tag_font).x + 16.0;
                                    let text_x = row.left() + 48.0;
                                    let text_w = (row.right() - tag_w - 24.0 - text_x).max(40.0);
                                    let title_font = theme::font_bold(13.5);
                                    let sub_font = theme::font(12.0);
                                    let title = theme::fit_text(ui, &item.title, &title_font, text_w);
                                    let sub = theme::fit_text(ui, &item.sub, &sub_font, text_w);
                                    let painter = ui.painter().clone();
                                    painter.text(
                                        Pos2::new(text_x, row.center().y - 8.0),
                                        Align2::LEFT_CENTER,
                                        title,
                                        title_font,
                                        p.text,
                                    );
                                    painter.text(
                                        Pos2::new(text_x, row.center().y + 9.0),
                                        Align2::LEFT_CENTER,
                                        sub,
                                        sub_font,
                                        p.text_muted,
                                    );
                                    let tone = match item.tag {
                                        "OK" | "Healthy" => Tone::Ok,
                                        "Warning" => Tone::Warn,
                                        "Error" | "Unreachable" | "Revoked" => Tone::Err,
                                        _ => Tone::Idle,
                                    };
                                    let (bg, tfg) = tone.colors(p);
                                    let chip = Rect::from_center_size(
                                        Pos2::new(row.right() - 12.0 - tag_w / 2.0, row.center().y),
                                        Vec2::new(tag_w, 20.0),
                                    );
                                    painter.rect_filled(chip, CornerRadius::same(theme::RADIUS), bg);
                                    painter.text(
                                        chip.center(),
                                        Align2::CENTER_CENTER,
                                        item.tag,
                                        tag_font,
                                        tfg,
                                    );
                                    if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                        picked = Some(item.target.clone());
                                    }
                                }
                            });
                        });
                    });
                // Bottom hairline so the dropdown reads as part of the bar.
                let r = ui.min_rect();
                ui.painter().hline(
                    r.x_range(),
                    r.bottom() - 0.5,
                    Stroke::new(1.0_f32, p.border),
                );
            });

        if let Some(i) = hover
            && ctx.input(|i| i.pointer.delta() != Vec2::ZERO)
        {
            self.palette_sel = i;
        }
        if let Some(t) = picked {
            self.activate_palette_item(t);
        }
    }
}
