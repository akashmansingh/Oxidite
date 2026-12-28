//! The GitHub strip at the top of the Changes dock: the branch's pull request, open issues,
//! and creating a pull request.

use crate::web_themes::UiPalette;
use eframe::egui::{self, RichText, ScrollArea, TextEdit, Vec2};
use oxidite_client::RestClient;
use oxidite_client::rest::{GitOpResponse, GithubItem, GithubOverview};
use std::sync::mpsc::{Receiver, channel};
use tokio::runtime::Runtime;

enum Reply {
    Overview(Result<GithubOverview, String>),
    Created(Result<GitOpResponse, String>),
}

#[derive(Default)]
pub struct GithubPanel {
    session: Option<String>,
    overview: GithubOverview,
    reply: Option<Receiver<Reply>>,
    creating: bool,
    title: String,
    body: String,
    draft: bool,
    message: Option<String>,
    logo: Option<egui::TextureHandle>,
    /// A form field has the keyboard.
    pub typing: bool,
}

/// Links come from the gateway: only web links to GitHub-style hosts over TLS are opened.
fn open_link(url: &str) {
    if url.starts_with("https://") {
        let _ = crate::host_control::open_url_in_default_browser(url);
    }
}

impl GithubPanel {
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

    fn create(&mut self, rt: &Runtime, rest: RestClient, ctx: egui::Context, session: String) {
        let (tx, rx) = channel();
        let (title, body, draft) = (self.title.clone(), self.body.clone(), self.draft);
        rt.spawn(async move {
            let result = rest
                .github_create_pr(&session, &title, &body, draft)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(Reply::Created(result));
            ctx.request_repaint();
        });
        self.message = Some("Creating pull request…".into());
        self.reply = Some(rx);
    }

    /// Returns true when the overview should be fetched again.
    fn poll(&mut self) -> bool {
        let Some(reply) = self.reply.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return false;
        };
        self.reply = None;
        match reply {
            Reply::Overview(Ok(overview)) => self.overview = overview,
            Reply::Overview(Err(e)) => self.message = Some(e),
            Reply::Created(Ok(done)) => {
                if done.ok {
                    self.creating = false;
                    self.title.clear();
                    self.body.clear();
                }
                self.message = Some(done.message);
                return done.ok;
            }
            Reply::Created(Err(e)) => self.message = Some(e),
        }
        false
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        p: &UiPalette,
        session: Option<&str>,
        rt: &Runtime,
        rest: Option<&RestClient>,
        ctx: &egui::Context,
    ) {
        self.typing = false;
        let (Some(session), Some(rest)) = (session, rest) else {
            return;
        };
        let mut reload = false;
        if self.session.as_deref() != Some(session) {
            *self = Self {
                session: Some(session.to_string()),
                logo: self.logo.take(),
                ..Self::default()
            };
            reload = true;
        }
        reload |= self.poll();
        let logo = self
            .logo
            .get_or_insert_with(|| {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [48, 48],
                    include_bytes!("../icons/logo-github.rgba"),
                );
                ctx.load_texture("oxidite-github-dock", image, egui::TextureOptions::LINEAR)
            })
            .id();
        let busy = self.reply.is_some();
        let mut submit = false;

        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::Image::new((logo, Vec2::splat(15.0))).tint(p.fg32()));
                    if let Some(pr) = &self.overview.pull_request {
                        if ui
                            .link(format!("PR #{}", pr.number))
                            .on_hover_text(&pr.title)
                            .clicked()
                        {
                            open_link(&pr.url);
                        }
                    } else if self.overview.available && ui.small_button("Create PR").clicked() {
                        self.creating = !self.creating;
                    }
                    if ui
                        .add_enabled(!busy, egui::Button::new("Refresh").small())
                        .clicked()
                    {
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
                if self.creating {
                    let title = ui.add(
                        TextEdit::singleline(&mut self.title)
                            .hint_text("Title")
                            .desired_width(f32::INFINITY),
                    );
                    let body = ui.add(
                        TextEdit::multiline(&mut self.body)
                            .hint_text("Description (push the branch first)")
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    );
                    self.typing = title.has_focus() || body.has_focus();
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.draft, "Draft");
                        let ready = !busy && !self.title.trim().is_empty();
                        submit = ui
                            .add_enabled(ready, egui::Button::new("Create pull request"))
                            .clicked();
                    });
                }
                if let Some(message) = &self.message {
                    ui.label(RichText::new(message).size(11.0).color(p.mute32()));
                }
                if self.overview.available {
                    issues(ui, p, &self.overview.issues);
                }
            });

        if submit {
            self.create(rt, rest.clone(), ctx.clone(), session.to_string());
        } else if reload && self.reply.is_none() {
            self.load(rt, rest.clone(), ctx.clone(), session.to_string());
        }
    }
}

fn issues(ui: &mut egui::Ui, p: &UiPalette, issues: &[GithubItem]) {
    egui::CollapsingHeader::new(format!("Issues ({})", issues.len()))
        .id_salt("github-issues")
        .show(ui, |ui| {
            ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                for issue in issues {
                    let text = RichText::new(format!("#{} {}", issue.number, issue.title))
                        .size(12.0)
                        .color(p.fg32());
                    if ui.link(text).clicked() {
                        open_link(&issue.url);
                    }
                }
            });
        });
}
