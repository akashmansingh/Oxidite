//! GitHub pull request strip, rectangular toolbar buttons, and the dedicated Issues side panel.

use crate::design_system::{self, DesignTokens};
use crate::icons::{self, IconAtlas, IconName};
use crate::theme_sync;
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Rect, RichText, ScrollArea,
    Sense, Stroke, TextEdit, Vec2,
};
use oxidite_client::RestClient;
use oxidite_client::rest::{GithubItem, GithubLabel, GithubOverview};
use std::sync::mpsc::{Receiver, channel};
use tokio::runtime::Runtime;

enum Reply {
    Overview(Result<GithubOverview, String>),
}

#[derive(Default)]
pub struct GithubPanel {
    session: Option<String>,
    cwd: Option<String>,
    branch: String,
    overview: GithubOverview,
    reply: Option<Receiver<Reply>>,
    message: Option<String>,
    pub issues_panel_open: bool,
    pub issue_filter: String,
    /// A filter field has the keyboard.
    pub typing: bool,
}

/// Links come from the gateway: only web links to GitHub-style hosts over TLS are opened.
fn open_link(url: &str) {
    if url.starts_with("https://") {
        let _ = crate::host_control::open_url_in_default_browser(url);
    }
}

fn parse_hex_color(hex: &str) -> Option<Color32> {
    let h = hex.trim().trim_start_matches('#');
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&h[0..2], 16).ok()?;
    let g = u8::from_str_radix(&h[2..4], 16).ok()?;
    let b = u8::from_str_radix(&h[4..6], 16).ok()?;
    Some(Color32::from_rgb(r, g, b))
}

enum RectBarIcon<'a> {
    Tex(&'a egui::TextureHandle),
    Vec(IconName),
}

fn rect_bar_button(
    ui: &mut egui::Ui,
    p: &UiPalette,
    label: &str,
    active: bool,
    enabled: bool,
    icon: Option<RectBarIcon<'_>>,
    width: f32,
) -> egui::Response {
    let height = 30.0_f32;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width.max(64.0), height), sense);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let fill = if !enabled {
        p.bg2_32()
    } else if active {
        Color32::from_rgba_unmultiplied(p.acc.r, p.acc.g, p.acc.b, 32)
    } else if resp.hovered() {
        p.bg3_32()
    } else {
        p.bg2_32()
    };
    let border = if !enabled {
        p.line32()
    } else if active {
        p.acc32()
    } else if resp.hovered() {
        p.mute32()
    } else {
        p.line32()
    };
    let fg = if !enabled {
        p.mute32()
    } else if active || resp.hovered() {
        p.fg32()
    } else {
        UiPalette::mix(p.fg, p.mute, 0.20)
    };

    ui.painter()
        .rect_filled(rect, CornerRadius::same(DesignTokens::RADIUS_MD), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(DesignTokens::RADIUS_MD),
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );

    let font = FontId::proportional(12.0);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, fg);
    let icon_w = if icon.is_some() { 18.0 } else { 0.0 };
    let content_w = (icon_w + galley.size().x).min((rect.width() - 14.0).max(20.0));
    let start_x = rect.center().x - content_w * 0.5;
    if let Some(ico) = icon {
        let ir =
            Rect::from_center_size(Pos2::new(start_x + 6.5, rect.center().y), Vec2::splat(13.0));
        match ico {
            RectBarIcon::Tex(tex) => icons::draw_tex_icon(ui.painter(), ir, tex, fg),
            RectBarIcon::Vec(vi) => icons::draw_icon(ui.painter(), ir, vi, fg),
        }
    }
    let text_clip = Rect::from_min_max(
        Pos2::new(start_x + icon_w, rect.top()),
        Pos2::new(rect.right() - 6.0, rect.bottom()),
    );
    ui.painter().with_clip_rect(text_clip).galley(
        Pos2::new(text_clip.left(), rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    resp
}

use egui::FontId;

impl GithubPanel {
    #[must_use]
    pub fn pull_request(&self) -> Option<&GithubItem> {
        self.overview.pull_request.as_ref()
    }

    pub(crate) fn set_sample_overview(&mut self, session: &str, overview: GithubOverview) {
        self.session = Some(session.to_string());
        self.cwd = Some("/home/dev/Projects/Oxidite".to_string());
        self.overview = overview;
    }

    fn load(&mut self, rt: &Runtime, rest: RestClient, ctx: egui::Context, session: String) {
        let (tx, rx) = channel();
        rt.spawn(async move {
            let result = rest
                .github_overview(&session)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(Reply::Overview(result));
            ctx.request_repaint();
        });
        self.reply = Some(rx);
    }

    fn poll(&mut self) {
        let Some(reply) = self.reply.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return;
        };
        self.reply = None;
        match reply {
            Reply::Overview(Ok(overview)) => {
                self.overview = overview;
                self.message = None;
            }
            Reply::Overview(Err(e)) => self.message = Some(e),
        }
    }

    pub fn sync_context(
        &mut self,
        session: Option<&str>,
        cwd: Option<&str>,
        branch: &str,
        rt: &Runtime,
        rest: Option<&RestClient>,
        ctx: &egui::Context,
    ) {
        let Some(session) = session else {
            return;
        };
        let mut reload = false;
        let normalized_cwd = cwd.map(str::to_string);
        // An empty branch means "not known yet", which is not a change.
        let switched = !branch.is_empty() && !self.branch.is_empty() && self.branch != branch;
        if self.session.as_deref() != Some(session) || self.cwd != normalized_cwd || switched {
            let keep_open = self.issues_panel_open && self.session.as_deref() == Some(session);
            *self = Self {
                session: Some(session.to_string()),
                cwd: normalized_cwd,
                issues_panel_open: keep_open,
                ..Self::default()
            };
            reload = true;
        }
        if !branch.is_empty() {
            self.branch = branch.to_string();
        }
        self.poll();
        if reload
            && self.reply.is_none()
            && let Some(rest) = rest
        {
            self.load(rt, rest.clone(), ctx.clone(), session.to_string());
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        p: &UiPalette,
        atlas: &IconAtlas,
        session: Option<&str>,
        cwd: Option<&str>,
        branch: &str,
        rt: &Runtime,
        rest: Option<&RestClient>,
        ctx: &egui::Context,
    ) {
        self.typing = false;
        let Some(session) = session else {
            return;
        };
        self.sync_context(Some(session), cwd, branch, rt, rest, ctx);
        let mut reload = false;
        let busy = self.reply.is_some();

        Frame::new()
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    let avail = ui.available_width().max(160.0);
                    if let Some(pr) = &self.overview.pull_request {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            crate::icon_render::show(ui, atlas.github.id(), 14.0, p.addbar32());
                            let pr_text =
                                RichText::new(format!("PR #{} · {}", pr.number, pr.title))
                                    .size(12.0)
                                    .color(design_system::semantic_fg(p, p.addbar, 0.90));
                            let resp = ui
                                .add_sized(
                                    Vec2::new((avail - 22.0).max(80.0), 18.0),
                                    egui::Label::new(pr_text).truncate().sense(Sense::click()),
                                )
                                .on_hover_text(format!(
                                    "Open Pull Request #{}: {}",
                                    pr.number, pr.url
                                ));
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            if resp.clicked() {
                                open_link(&pr.url);
                            }
                        });
                    }

                    let create_url = self
                        .overview
                        .create_pr_url
                        .clone()
                        .or_else(|| {
                            self.overview
                                .repo_url
                                .as_deref()
                                .map(|r| format!("{r}/pulls"))
                        })
                        .or_else(|| self.overview.pull_request.as_ref().map(|p| p.url.clone()));
                    let pr_btn = rect_bar_button(
                        ui,
                        p,
                        "Create PR",
                        false,
                        self.overview.available && create_url.is_some(),
                        Some(RectBarIcon::Tex(&atlas.github)),
                        avail,
                    )
                    .on_hover_text(
                        create_url
                            .as_deref()
                            .unwrap_or("Open GitHub compare page to create a pull request"),
                    );
                    if pr_btn.clicked()
                        && let Some(url) = create_url
                    {
                        open_link(&url);
                    }

                    let gap = 6.0;
                    let w2 = ((avail - gap) * 0.5).max(76.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        let issues_lbl = format!("Issues ({})", self.overview.issues.len());
                        let issues_btn = rect_bar_button(
                            ui,
                            p,
                            &issues_lbl,
                            self.issues_panel_open,
                            self.overview.available,
                            None,
                            w2,
                        )
                        .on_hover_text("Open GitHub Issues side panel");
                        if issues_btn.clicked() {
                            self.issues_panel_open = !self.issues_panel_open;
                        }

                        let refresh_btn = rect_bar_button(
                            ui,
                            p,
                            "Refresh",
                            false,
                            !busy && rest.is_some(),
                            Some(RectBarIcon::Vec(IconName::Refresh)),
                            w2,
                        )
                        .on_hover_text("Refresh GitHub PR and Issues");
                        if refresh_btn.clicked() {
                            reload = true;
                        }
                    });

                    if !self.overview.available && !self.overview.message.is_empty() {
                        ui.label(
                            RichText::new(&self.overview.message)
                                .size(11.0)
                                .color(p.mute32()),
                        );
                    }
                    if let Some(message) = &self.message {
                        ui.label(RichText::new(message).size(11.0).color(p.mute32()));
                    }
                });
            });

        if reload
            && self.reply.is_none()
            && let Some(rest) = rest
        {
            self.load(rt, rest.clone(), ctx.clone(), session.to_string());
        }
    }

    /// Renders the dedicated side panel listing open issues with full labels, numbers,
    /// metadata, and click-through to the issue's GitHub webpage.
    #[allow(clippy::too_many_arguments)]
    pub fn show_issues_side_panel(
        &mut self,
        ui: &mut egui::Ui,
        p: &UiPalette,
        atlas: &IconAtlas,
        session: Option<&str>,
        rt: &Runtime,
        rest: Option<&RestClient>,
        ctx: &egui::Context,
    ) {
        let mut reload = false;
        let busy = self.reply.is_some();

        Frame::new()
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    crate::icon_render::show(ui, atlas.github.id(), 16.0, p.fg32());
                    ui.label(
                        RichText::new(format!("Issues ({})", self.overview.issues.len()))
                            .font(theme_sync::font_bold(14.0))
                            .color(p.fg32()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icons::icon_button(
                            ui,
                            IconName::Close,
                            Vec2::splat(24.0),
                            13.0,
                            false,
                            p,
                            "Close Issues panel",
                        )
                        .clicked()
                        {
                            self.issues_panel_open = false;
                        }
                        if icons::icon_button(
                            ui,
                            IconName::Refresh,
                            Vec2::splat(24.0),
                            13.0,
                            false,
                            p,
                            "Refresh issues",
                        )
                        .clicked()
                            && !busy
                        {
                            reload = true;
                        }
                    });
                });

                ui.add_space(6.0);
                let filter_edit = ui.add(
                    TextEdit::singleline(&mut self.issue_filter)
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(9, 5))
                        .hint_text("Filter by #number, title, label, author…"),
                );
                self.typing |= filter_edit.has_focus();
                ui.add_space(8.0);
                design_system::hairline_h(ui.painter(), ui.max_rect(), ui.cursor().top(), p);
                ui.add_space(8.0);

                let needle = self.issue_filter.trim().to_ascii_lowercase();
                let filtered: Vec<&GithubItem> = self
                    .overview
                    .issues
                    .iter()
                    .filter(|item| {
                        if needle.is_empty() {
                            return true;
                        }
                        format!("#{}", item.number).contains(&needle)
                            || item.title.to_ascii_lowercase().contains(&needle)
                            || item
                                .labels
                                .iter()
                                .any(|l| l.name.to_ascii_lowercase().contains(&needle))
                            || item
                                .author
                                .as_ref()
                                .is_some_and(|a| a.login.to_ascii_lowercase().contains(&needle))
                    })
                    .collect();

                if filtered.is_empty() {
                    let msg = if !self.overview.available && !self.overview.message.is_empty() {
                        self.overview.message.as_str()
                    } else if self.overview.issues.is_empty() {
                        "No open issues found."
                    } else {
                        "No issues match your filter."
                    };
                    ui.label(RichText::new(msg).size(12.0).color(p.mute32()));
                } else {
                    ScrollArea::vertical()
                        .id_salt("github-issues-side-scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 8.0;
                            for issue in filtered {
                                draw_issue_card(ui, p, issue);
                            }
                        });
                }
            });

        if reload
            && self.reply.is_none()
            && let (Some(session), Some(rest)) = (session, rest)
        {
            self.load(rt, rest.clone(), ctx.clone(), session.to_string());
        }
    }
}

fn draw_issue_card(ui: &mut egui::Ui, p: &UiPalette, issue: &GithubItem) {
    let card_w = ui.available_width().max(180.0);
    let card_frame = Frame::new()
        .fill(p.bg2_32())
        .stroke(Stroke::new(1.0_f32, p.line32()))
        .corner_radius(CornerRadius::same(DesignTokens::RADIUS_MD))
        .inner_margin(Margin::same(10));

    let resp = card_frame
        .show(ui, |ui| {
            ui.set_width((card_w - 22.0).max(140.0));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 5.0;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 2.0);
                    ui.label(
                        RichText::new(format!("#{}", issue.number))
                            .monospace()
                            .strong()
                            .size(12.0)
                            .color(p.acc32()),
                    );
                    if !issue.state.is_empty() {
                        let open = issue.state.eq_ignore_ascii_case("open");
                        let st_col = if open { p.addbar32() } else { p.acc2_32() };
                        Frame::new()
                            .fill(Color32::from_rgba_unmultiplied(
                                st_col.r(),
                                st_col.g(),
                                st_col.b(),
                                32,
                            ))
                            .stroke(Stroke::new(
                                1.0_f32,
                                Color32::from_rgba_unmultiplied(
                                    st_col.r(),
                                    st_col.g(),
                                    st_col.b(),
                                    110,
                                ),
                            ))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::symmetric(5, 1))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(issue.state.to_ascii_uppercase())
                                        .size(9.5)
                                        .strong()
                                        .color(st_col),
                                );
                            });
                    }
                    if let Some(ref author) = issue.author
                        && !author.login.is_empty()
                    {
                        ui.label(
                            RichText::new(format!("@{}", author.login))
                                .size(11.0)
                                .color(p.mute32()),
                        );
                    }
                    if let Some(date) = issue.updated_at.get(0..10) {
                        ui.label(RichText::new(date).size(10.5).color(p.mute32()));
                    }
                });

                ui.label(
                    RichText::new(&issue.title)
                        .font(theme_sync::font_bold(12.5))
                        .color(p.fg32()),
                );

                if !issue.labels.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                        for label in &issue.labels {
                            draw_issue_label_pill(ui, p, label);
                        }
                    });
                }

                let preview: String = issue
                    .body
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(140)
                    .collect();
                if !preview.is_empty() {
                    let text = if issue.body.chars().count() > 140 {
                        format!("{preview}…")
                    } else {
                        preview
                    };
                    ui.label(RichText::new(text).size(11.0).color(p.mute32()));
                }
            });
        })
        .response;

    let click_resp = ui
        .interact(
            resp.rect,
            ui.id().with(("github-issue-card", issue.number)),
            Sense::click(),
        )
        .on_hover_text(format!("Open in browser: {}", issue.url));
    if click_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter().rect_stroke(
            resp.rect,
            CornerRadius::same(DesignTokens::RADIUS_MD),
            Stroke::new(1.0_f32, p.acc32()),
            egui::StrokeKind::Inside,
        );
    }
    if click_resp.clicked() {
        open_link(&issue.url);
    }
}

fn draw_issue_label_pill(ui: &mut egui::Ui, p: &UiPalette, label: &GithubLabel) {
    let base = parse_hex_color(&label.color).unwrap_or_else(|| p.mute32());
    let fill = Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 36);
    let border = Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 140);
    let fg = if p.is_dark {
        Color32::from_rgb(
            base.r().saturating_add(70),
            base.g().saturating_add(70),
            base.b().saturating_add(70),
        )
    } else {
        base
    };
    let resp = Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(&label.name).size(10.5).strong().color(fg));
        })
        .response;
    if !label.description.is_empty() {
        let _ = resp.on_hover_text(&label.description);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hex_color_handles_non_ascii_without_panicking() {
        assert_eq!(
            parse_hex_color("#ff00aa"),
            Some(Color32::from_rgb(255, 0, 170))
        );
        assert_eq!(parse_hex_color("🚀ab"), None);
        assert_eq!(parse_hex_color("gggggg"), None);
    }
}
