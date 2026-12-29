//! Unified New Session & SSH Connect modal (`#newdlg`).
//!
//! Includes segmented mode switching (`Local Shell`, `PowerShell`, `SSH Remote`), fast-launch
//! coding agent chips with official brand icons, optional isolated Git worktree creation, and
//! clean SSH authentication fields with secret clearing on close.

use crate::icons::{self, IconAtlas, IconName};
use crate::theme_sync;
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Frame, Layout, Margin, Order, Pos2, Rect, RichText,
    Sense, Stroke, TextEdit, Vec2,
};
use oxidite_proto::{AgentCliInfo, AuthSpec, BackendSpec, Multiplexer, ShellProfileInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionKindChoice {
    #[default]
    LocalShell,
    Ssh,
    Telnet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshAuthChoice {
    Password,
    PublicKey,
    Interactive,
}

pub struct NewSessionRequest {
    pub backend: BackendSpec,
    pub label: String,
    pub worktree_branch: Option<String>,
    pub startup_command: Option<String>,
}

pub struct NewSessionModalState {
    pub open: bool,
    pub kind: SessionKindChoice,
    pub local_available: bool,
    pub powershell_available: bool,
    pub selected_shell_id: Option<String>,
    pub shell_profiles: Vec<ShellProfileInfo>,
    pub agent_clis: Vec<AgentCliInfo>,
    pub cwd: String,
    pub create_worktree: bool,
    pub worktree_branch: String,
    pub host: String,
    pub port_text: String,
    pub user: String,
    pub auth_choice: SshAuthChoice,
    pub password: String,
    pub key_path: String,
    pub passphrase: String,
    pub use_tmux: bool,
    pub error: Option<String>,
}

impl Default for NewSessionModalState {
    fn default() -> Self {
        Self {
            open: false,
            kind: SessionKindChoice::LocalShell,
            local_available: true,
            powershell_available: cfg!(windows),
            selected_shell_id: None,
            shell_profiles: Vec::new(),
            agent_clis: default_agent_clis(),
            cwd: String::new(),
            create_worktree: false,
            worktree_branch: String::new(),
            host: String::new(),
            port_text: "22".to_string(),
            user: String::new(),
            auth_choice: SshAuthChoice::Password,
            password: String::new(),
            key_path: "~/.ssh/id_ed25519".to_string(),
            passphrase: String::new(),
            use_tmux: true,
            error: None,
        }
    }
}

fn seg_pill(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
    enabled: bool,
    p: &UiPalette,
    width: f32,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::click());
    let bg = if selected {
        p.bg3_32()
    } else if enabled && resp.hovered() {
        p.bg2_32()
    } else {
        Color32::TRANSPARENT
    };
    let border = if selected {
        p.acc32()
    } else if enabled && resp.hovered() {
        p.mute32()
    } else {
        p.line32()
    };
    let fg = if !enabled {
        Color32::from_rgba_unmultiplied(p.mute.r, p.mute.g, p.mute.b, 110)
    } else if selected {
        p.fg32()
    } else {
        p.mute32()
    };
    ui.painter().rect_filled(rect, CornerRadius::same(5), bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(5),
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );
    let font = if selected {
        theme_sync::font_bold(12.5)
    } else {
        FontId::proportional(12.5)
    };
    ui.painter()
        .text(rect.center(), egui::Align2::CENTER_CENTER, label, font, fg);
    enabled && resp.clicked()
}

fn default_agent_clis() -> Vec<AgentCliInfo> {
    [
        ("claude", "Claude", "claude"),
        ("codex", "Codex", "codex"),
        ("antigravity", "Antigravity", "agy"),
        ("opencode", "OpenCode", "opencode"),
        ("hermes", "Hermes", "hermes"),
        ("aider", "Aider", "aider"),
        ("cline", "Cline", "cline"),
        ("devin", "Devin", "devin"),
        ("cursor", "Cursor", "cursor-agent"),
    ]
    .into_iter()
    .map(|(id, label, command)| AgentCliInfo {
        id: id.to_string(),
        label: label.to_string(),
        command: command.to_string(),
        installed: false,
        source: "builtin".to_string(),
    })
    .collect()
}

fn agent_chip(
    ui: &mut egui::Ui,
    atlas: &IconAtlas,
    agent: &AgentCliInfo,
    max_w: f32,
    p: &UiPalette,
) -> bool {
    let fg = if ui.is_enabled() && agent.installed {
        p.fg32()
    } else {
        p.mute32()
    };
    let gal = ui
        .painter()
        .layout_no_wrap(agent.label.clone(), FontId::proportional(12.0), fg);
    let dot_reserve = if agent.installed { 12.0 } else { 0.0 };
    let chip_w = (gal.size().x + 40.0 + dot_reserve).clamp(88.0, max_w.max(88.0));
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(chip_w, 30.0), Sense::click());
    let bg = if resp.hovered() {
        p.bg3_32()
    } else {
        p.bg2_32()
    };
    let border = if resp.hovered() {
        p.acc32()
    } else {
        p.line32()
    };
    ui.painter().rect_filled(rect, CornerRadius::same(5), bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(5),
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );
    let ico_r = Rect::from_center_size(
        Pos2::new(rect.left() + 15.0, rect.center().y),
        Vec2::splat(15.0),
    );
    icons::draw_agent_badge(
        ui.painter(),
        ico_r,
        atlas,
        Some(agent.id.as_str()),
        None,
        false,
        p,
    );
    let text_col = if resp.hovered() { p.fg32() } else { fg };
    let clip = Rect::from_min_max(
        Pos2::new(ico_r.right() + 7.0, rect.top()),
        Pos2::new(
            (rect.right() - 8.0 - dot_reserve).max(ico_r.right() + 8.0),
            rect.bottom(),
        ),
    );
    ui.painter().with_clip_rect(clip).galley(
        Pos2::new(clip.left(), rect.center().y - gal.size().y * 0.5),
        gal,
        text_col,
    );
    if agent.installed {
        ui.painter().circle_filled(
            Pos2::new(rect.right() - 10.0, rect.center().y),
            3.0,
            p.addbar32(),
        );
    }
    let status = if agent.installed {
        "detected in PATH"
    } else {
        "launch command"
    };
    resp.on_hover_text(format!(
        "Fast-launch {} (`{}`) · {status} ({})",
        agent.label, agent.command, agent.source
    ))
    .clicked()
}

impl NewSessionModalState {
    pub fn open_local(&mut self, default_cwd: Option<&str>) {
        self.open = true;
        if let Some(c) = default_cwd
            && self.cwd.trim().is_empty()
        {
            self.cwd = c.to_string();
        }
        self.kind = if self.local_available || self.powershell_available {
            SessionKindChoice::LocalShell
        } else {
            SessionKindChoice::Ssh
        };
        if self.selected_shell_id.is_none() {
            self.selected_shell_id = self
                .shell_profiles
                .iter()
                .find(|p| p.is_default)
                .map(|p| p.id.clone());
        }
        self.error = None;
    }

    pub fn reset_secrets(&mut self) {
        self.password.clear();
        self.passphrase.clear();
        self.error = None;
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        p: &UiPalette,
        atlas: &IconAtlas,
    ) -> Option<NewSessionRequest> {
        if !self.open {
            return None;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.open = false;
            self.reset_secrets();
            return None;
        }

        let sr = ctx.screen_rect();
        egui::Area::new(egui::Id::new("oxidite-new-session-backdrop"))
            .order(Order::Middle)
            .fixed_pos(sr.min)
            .show(ctx, |ui| {
                let (bg_r, resp) = ui.allocate_exact_size(sr.size(), Sense::click());
                ui.painter()
                    .rect_filled(bg_r, 0, Color32::from_rgba_unmultiplied(0, 0, 0, 150));
                if resp.clicked() {
                    self.open = false;
                    self.reset_secrets();
                }
            });
        if !self.open {
            return None;
        }

        let mut result = None;
        let mut close = false;
        let mod_w = (sr.width() - 32.0).clamp(380.0, 520.0);
        let mod_h = (sr.height() - 40.0).clamp(360.0, 680.0);

        egui::Window::new("New session")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .order(Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([mod_w, mod_h])
            .frame(
                Frame::window(&ctx.style())
                    .fill(p.bg32())
                    .stroke(Stroke::new(1.0_f32, p.line32()))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::same(22)),
            )
            .show(ctx, |ui| {
                // Header
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(
                            RichText::new("New session")
                                .font(theme_sync::font_bold(18.0))
                                .color(p.fg32()),
                        );
                        ui.label(
                            RichText::new(
                                "Start a local shell, fast-launch an agent, or connect over SSH or Telnet.",
                            )
                            .size(12.0)
                            .color(p.mute32()),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                        if icons::icon_button(
                            ui,
                            IconName::Close,
                            Vec2::splat(26.0),
                            13.0,
                            false,
                            p,
                            "Close (Esc)",
                        )
                        .clicked()
                        {
                            close = true;
                        }
                    });
                });
                ui.add_space(12.0);

                // Segmented session type bar
                let pill_w = ((ui.available_width() - 16.0) / 3.0).max(100.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if seg_pill(
                        ui,
                        "Local Shell / Profiles",
                        self.kind == SessionKindChoice::LocalShell,
                        self.local_available || self.powershell_available,
                        p,
                        pill_w,
                    ) {
                        self.kind = SessionKindChoice::LocalShell;
                        self.error = None;
                    }
                    if seg_pill(
                        ui,
                        "SSH Remote",
                        self.kind == SessionKindChoice::Ssh,
                        true,
                        p,
                        pill_w,
                    ) {
                        self.kind = SessionKindChoice::Ssh;
                        if self.port_text.trim() == "23" {
                            self.port_text = "22".into();
                        }
                        self.error = None;
                    }
                    if seg_pill(
                        ui,
                        "Telnet",
                        self.kind == SessionKindChoice::Telnet,
                        true,
                        p,
                        pill_w,
                    ) {
                        self.kind = SessionKindChoice::Telnet;
                        if self.port_text.trim() == "22" {
                            self.port_text = "23".into();
                        }
                        self.error = None;
                    }
                });
                ui.add_space(14.0);

                egui::ScrollArea::vertical()
                    .id_salt("oxidite-new-session-scroll")
                    .max_height((mod_h - 175.0).max(180.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if self.kind == SessionKindChoice::LocalShell {
                            ui.label(
                                RichText::new("Shell profile")
                                    .font(theme_sync::font_bold(12.5))
                                    .color(p.fg32()),
                            );
                            ui.add_space(5.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                if self.shell_profiles.is_empty() {
                                    if seg_pill(
                                        ui,
                                        "Default Shell",
                                        self.selected_shell_id.is_none(),
                                        self.local_available,
                                        p,
                                        130.0,
                                    ) {
                                        self.selected_shell_id = None;
                                    }
                                    if self.powershell_available
                                        && seg_pill(
                                            ui,
                                            "PowerShell",
                                            self.selected_shell_id.as_deref()
                                                == Some("SystemPowerShell"),
                                            true,
                                            p,
                                            130.0,
                                        )
                                    {
                                        self.selected_shell_id =
                                            Some("SystemPowerShell".to_string());
                                    }
                                } else {
                                    let avail_w = ui.available_width().max(140.0);
                                    for prof in &self.shell_profiles {
                                        let is_sel = self.selected_shell_id.as_deref()
                                            == Some(prof.id.as_str())
                                            || (self.selected_shell_id.is_none() && prof.is_default);
                                        let font = if is_sel {
                                            theme_sync::font_bold(12.0)
                                        } else {
                                            FontId::proportional(12.0)
                                        };
                                        let text_col = if is_sel { p.fg32() } else { p.mute32() };
                                        let label_gal = ui.painter().layout_no_wrap(
                                            prof.label.clone(),
                                            font,
                                            text_col,
                                        );
                                        let chip_w = (label_gal.size().x + 42.0).clamp(108.0, avail_w);
                                        let (rect, resp) = ui.allocate_exact_size(
                                            Vec2::new(chip_w, 30.0),
                                            Sense::click(),
                                        );
                                        let bg = if is_sel {
                                            p.bg3_32()
                                        } else if resp.hovered() {
                                            p.bg2_32()
                                        } else {
                                            Color32::TRANSPARENT
                                        };
                                        let border = if is_sel {
                                            p.acc32()
                                        } else if resp.hovered() {
                                            p.mute32()
                                        } else {
                                            p.line32()
                                        };
                                        ui.painter().rect_filled(
                                            rect,
                                            CornerRadius::same(5),
                                            bg,
                                        );
                                        ui.painter().rect_stroke(
                                            rect,
                                            CornerRadius::same(5),
                                            Stroke::new(1.0_f32, border),
                                            egui::StrokeKind::Inside,
                                        );
                                        let ico_r = Rect::from_center_size(
                                            Pos2::new(rect.left() + 15.0, rect.center().y),
                                            Vec2::splat(15.0),
                                        );
                                        icons::draw_agent_badge(
                                            ui.painter(),
                                            ico_r,
                                            atlas,
                                            None,
                                            Some(prof.kind.as_str()),
                                            false,
                                            p,
                                        );
                                        let text_clip = Rect::from_min_max(
                                            Pos2::new(ico_r.right() + 7.0, rect.top()),
                                            Pos2::new(
                                                (rect.right() - 10.0).max(ico_r.right() + 8.0),
                                                rect.bottom(),
                                            ),
                                        );
                                        ui.painter().with_clip_rect(text_clip).galley(
                                            Pos2::new(
                                                text_clip.left(),
                                                rect.center().y - label_gal.size().y * 0.5,
                                            ),
                                            label_gal,
                                            text_col,
                                        );
                                        let tip = prof
                                            .shortcut
                                            .as_deref()
                                            .map(|s| format!("{} ({s})", prof.label))
                                            .unwrap_or_else(|| prof.label.clone());
                                        if resp.on_hover_text(tip).clicked() {
                                            self.selected_shell_id = Some(prof.id.clone());
                                        }
                                    }
                                }
                            });
                            ui.add_space(10.0);

                            ui.label(
                                RichText::new("Working folder")
                                    .font(theme_sync::font_bold(12.5))
                                    .color(p.fg32()),
                            );
                            ui.add_space(4.0);
                            ui.add(
                                TextEdit::singleline(&mut self.cwd)
                                    .desired_width(f32::INFINITY)
                                    .margin(Margin::symmetric(10, 7))
                                    .hint_text("Leave blank for home folder"),
                            );
                            ui.add_space(10.0);

                            Frame::new()
                                .fill(p.bg2_32())
                                .stroke(Stroke::new(1.0_f32, p.line32()))
                                .corner_radius(CornerRadius::same(5))
                                .inner_margin(Margin::same(10))
                                .show(ui, |ui| {
                                    crate::design_system::oxidite_checkbox(
                                        ui,
                                        p,
                                        &mut self.create_worktree,
                                        RichText::new("Create isolated Git worktree branch")
                                            .color(p.fg32()),
                                    );
                                    if self.create_worktree {
                                        ui.add_space(6.0);
                                        ui.add(
                                            TextEdit::singleline(&mut self.worktree_branch)
                                                .desired_width(f32::INFINITY)
                                                .margin(Margin::symmetric(10, 6))
                                                .hint_text("feat/task-name"),
                                        );
                                    }
                                });

                            ui.add_space(12.0);
                            ui.label(
                                RichText::new("Quick launch coding agent")
                                    .font(theme_sync::font_bold(12.5))
                                    .color(p.fg32()),
                            );
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                let avail_w = ui.available_width().max(120.0);
                                let default_list;
                                let agents: &[AgentCliInfo] = if self.agent_clis.is_empty() {
                                    default_list = default_agent_clis();
                                    &default_list
                                } else {
                                    &self.agent_clis
                                };
                                for agent in agents {
                                    if agent_chip(ui, atlas, agent, avail_w, p) {
                                        let cwd_opt = (!self.cwd.trim().is_empty())
                                            .then(|| self.cwd.trim().to_string());
                                        let wt = if self.create_worktree {
                                            let b = self.worktree_branch.trim();
                                            if b.is_empty() {
                                                self.error = Some(
                                                    "Enter a branch name for the new Git worktree."
                                                        .to_string(),
                                                );
                                                return;
                                            }
                                            Some(b.to_string())
                                        } else {
                                            None
                                        };
                                        result = Some(NewSessionRequest {
                                            backend: BackendSpec::LocalPty {
                                                shell: self.selected_shell_id.clone(),
                                                cwd: cwd_opt,
                                            },
                                            label: agent.label.clone(),
                                            worktree_branch: wt,
                                            startup_command: Some(format!("{}\r", agent.command)),
                                        });
                                        close = true;
                                    }
                                }
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "Auto-detects PATH tools & custom CLIs in ~/.oxidite/agents.json",
                                )
                                .size(11.0)
                                .color(p.mute32()),
                            );
                        } else {
                            // Remote connect card (SSH and Telnet share host and port)
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.set_width((ui.available_width() - 92.0).max(160.0));
                                    ui.label(
                                        RichText::new("Host or IP")
                                            .font(theme_sync::font_bold(12.0))
                                            .color(p.fg32()),
                                    );
                                    ui.add_space(3.0);
                                    ui.add(
                                        TextEdit::singleline(&mut self.host)
                                            .desired_width(f32::INFINITY)
                                            .margin(Margin::symmetric(10, 6))
                                            .hint_text("192.168.1.20 or server.ts.net"),
                                    );
                                });
                                ui.add_space(8.0);
                                ui.vertical(|ui| {
                                    ui.set_width(78.0);
                                    ui.label(
                                        RichText::new("Port")
                                            .font(theme_sync::font_bold(12.0))
                                            .color(p.fg32()),
                                    );
                                    ui.add_space(3.0);
                                    ui.add(
                                        TextEdit::singleline(&mut self.port_text)
                                            .desired_width(f32::INFINITY)
                                            .margin(Margin::symmetric(10, 6)),
                                    );
                                });
                            });
                            if self.kind == SessionKindChoice::Telnet {
                                ui.add_space(10.0);
                                ui.label(
                                    RichText::new(
                                        "Telnet is not encrypted. Anyone on the network can read what \
                                         you type, passwords included. Use SSH where you can.",
                                    )
                                    .size(12.0)
                                    .color(p.delbar32()),
                                );
                            } else {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("Username")
                                    .font(theme_sync::font_bold(12.0))
                                    .color(p.fg32()),
                            );
                            ui.add_space(3.0);
                            ui.add(
                                TextEdit::singleline(&mut self.user)
                                    .desired_width(f32::INFINITY)
                                    .margin(Margin::symmetric(10, 6))
                                    .hint_text("ubuntu"),
                            );
                            ui.add_space(10.0);

                            ui.label(
                                RichText::new("Authentication")
                                    .font(theme_sync::font_bold(12.0))
                                    .color(p.fg32()),
                            );
                            ui.add_space(4.0);
                            let apw = ((ui.available_width() - 12.0) / 3.0).max(80.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if seg_pill(
                                    ui,
                                    "Password",
                                    self.auth_choice == SshAuthChoice::Password,
                                    true,
                                    p,
                                    apw,
                                ) {
                                    self.auth_choice = SshAuthChoice::Password;
                                }
                                if seg_pill(
                                    ui,
                                    "SSH Key",
                                    self.auth_choice == SshAuthChoice::PublicKey,
                                    true,
                                    p,
                                    apw,
                                ) {
                                    self.auth_choice = SshAuthChoice::PublicKey;
                                }
                                if seg_pill(
                                    ui,
                                    "2FA / Prompt",
                                    self.auth_choice == SshAuthChoice::Interactive,
                                    true,
                                    p,
                                    apw,
                                ) {
                                    self.auth_choice = SshAuthChoice::Interactive;
                                }
                            });
                            ui.add_space(8.0);

                            match self.auth_choice {
                                SshAuthChoice::Password => {
                                    ui.label(
                                        RichText::new("Password")
                                            .size(12.0)
                                            .color(p.mute32()),
                                    );
                                    ui.add_space(3.0);
                                    ui.add(
                                        TextEdit::singleline(&mut self.password)
                                            .desired_width(f32::INFINITY)
                                            .margin(Margin::symmetric(10, 6))
                                            .password(true),
                                    );
                                }
                                SshAuthChoice::PublicKey => {
                                    ui.label(
                                        RichText::new("Private key path")
                                            .size(12.0)
                                            .color(p.mute32()),
                                    );
                                    ui.add_space(3.0);
                                    ui.add(
                                        TextEdit::singleline(&mut self.key_path)
                                            .desired_width(f32::INFINITY)
                                            .margin(Margin::symmetric(10, 6)),
                                    );
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new("Key passphrase (optional)")
                                            .size(12.0)
                                            .color(p.mute32()),
                                    );
                                    ui.add_space(3.0);
                                    ui.add(
                                        TextEdit::singleline(&mut self.passphrase)
                                            .desired_width(f32::INFINITY)
                                            .margin(Margin::symmetric(10, 6))
                                            .password(true),
                                    );
                                }
                                SshAuthChoice::Interactive => {
                                    Frame::new()
                                        .fill(p.bg2_32())
                                        .stroke(Stroke::new(1.0_f32, p.line32()))
                                        .corner_radius(CornerRadius::same(7))
                                        .inner_margin(Margin::same(10))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(
                                                    "Prompts from the remote host (passwords, OTP, 2FA) will be shown securely inside the session pane.",
                                                )
                                                .size(12.0)
                                                .color(p.mute32()),
                                            );
                                        });
                                }
                            }
                            ui.add_space(10.0);
                            crate::design_system::oxidite_checkbox(
                                ui,
                                p,
                                &mut self.use_tmux,
                                RichText::new("Keep shell alive with tmux if connection drops")
                                    .size(12.5)
                                    .color(p.fg32()),
                            );
                            }
                        }
                    });

                if let Some(ref err) = self.error {
                    ui.add_space(8.0);
                    ui.label(RichText::new(err).size(12.0).color(p.delbar32()));
                }

                ui.add_space(14.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let start_lbl = match self.kind {
                        SessionKindChoice::LocalShell => "Start session",
                        SessionKindChoice::Ssh => "Connect SSH",
                        SessionKindChoice::Telnet => "Connect Telnet",
                    };
                    let start_btn = egui::Button::new(
                        RichText::new(start_lbl)
                            .font(theme_sync::font_bold(12.5))
                            .color(p.bg32()),
                    )
                    .fill(p.fg32())
                    .corner_radius(CornerRadius::same(5))
                    .min_size(Vec2::new(112.0, 32.0));
                    if ui.add(start_btn).clicked() {
                        match self.kind {
                            SessionKindChoice::LocalShell => {
                                let cwd_opt = (!self.cwd.trim().is_empty())
                                    .then(|| self.cwd.trim().to_string());
                                let wt = if self.create_worktree {
                                    let b = self.worktree_branch.trim();
                                    if b.is_empty() {
                                        self.error = Some(
                                            "Enter a branch name for the new Git worktree."
                                                .to_string(),
                                        );
                                        return;
                                    }
                                    Some(b.to_string())
                                } else {
                                    None
                                };
                                let prof_label = self
                                    .selected_shell_id
                                    .as_deref()
                                    .and_then(|sid| {
                                        self.shell_profiles
                                            .iter()
                                            .find(|p| p.id == sid)
                                            .map(|p| p.label.clone())
                                    })
                                    .or_else(|| {
                                        self.selected_shell_id.clone()
                                    })
                                    .unwrap_or_else(|| "shell".to_string());
                                let label = cwd_opt
                                    .as_deref()
                                    .and_then(|c| {
                                        c.rsplit(['/', '\\'])
                                            .find(|seg| !seg.is_empty())
                                            .map(str::to_string)
                                    })
                                    .unwrap_or(prof_label);
                                result = Some(NewSessionRequest {
                                    backend: BackendSpec::LocalPty {
                                        shell: self.selected_shell_id.clone(),
                                        cwd: cwd_opt,
                                    },
                                    label,
                                    worktree_branch: wt,
                                    startup_command: None,
                                });
                                close = true;
                            }
                            SessionKindChoice::Telnet => {
                                let host = self.host.trim();
                                let port = self.port_text.trim().parse::<u16>().unwrap_or(0);
                                if host.is_empty() || port == 0 {
                                    self.error = Some("Enter a valid host and port.".to_string());
                                } else {
                                    result = Some(NewSessionRequest {
                                        backend: BackendSpec::Telnet {
                                            host: host.to_string(),
                                            port,
                                        },
                                        label: format!("telnet {host}"),
                                        worktree_branch: None,
                                        startup_command: None,
                                    });
                                    close = true;
                                }
                            }
                            SessionKindChoice::Ssh => {
                                let host = self.host.trim();
                                let user = self.user.trim();
                                let port = self.port_text.trim().parse::<u16>().unwrap_or(0);
                                if host.is_empty() || user.is_empty() || port == 0 {
                                    self.error =
                                        Some("Enter valid host, port, and user.".to_string());
                                } else {
                                    let auth = match self.auth_choice {
                                        SshAuthChoice::Password => {
                                            AuthSpec::Password(self.password.clone())
                                        }
                                        SshAuthChoice::PublicKey => AuthSpec::PublicKey {
                                            key_path: self.key_path.trim().to_string(),
                                            passphrase: (!self.passphrase.is_empty())
                                                .then(|| self.passphrase.clone()),
                                        },
                                        SshAuthChoice::Interactive => AuthSpec::Interactive,
                                    };
                                    result = Some(NewSessionRequest {
                                        backend: BackendSpec::Ssh {
                                            host: host.to_string(),
                                            port,
                                            user: user.to_string(),
                                            auth,
                                            multiplexer: if self.use_tmux {
                                                Multiplexer::Tmux
                                            } else {
                                                Multiplexer::None
                                            },
                                        },
                                        label: format!("{user}@{host}"),
                                        worktree_branch: None,
                                        startup_command: None,
                                    });
                                    close = true;
                                }
                            }
                        }
                    }
                    let cancel_btn = egui::Button::new(
                        RichText::new("Cancel").size(12.5).color(p.fg32()),
                    )
                    .fill(p.bg2_32())
                    .stroke(Stroke::new(1.0_f32, p.line32()))
                    .corner_radius(CornerRadius::same(5))
                    .min_size(Vec2::new(78.0, 32.0));
                    if ui.add(cancel_btn).clicked() {
                        close = true;
                    }
                });
            });

        if close {
            self.open = false;
            self.reset_secrets();
        }
        result
    }
}
