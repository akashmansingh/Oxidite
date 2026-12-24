//! Unified New Session modal (`#newdlg`): local shell, System PowerShell, optional CWD &
//! isolated Git worktree creation, and remote SSH connections with secret zeroing on close.

use crate::web_themes::UiPalette;
use eframe::egui::{self, CornerRadius, Frame, Margin, RichText, Stroke, TextEdit};
use oxidite_proto::{AuthSpec, BackendSpec, Multiplexer};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionKindChoice {
    #[default]
    LocalShell,
    SystemPowerShell,
    Ssh,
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
}

pub struct NewSessionModalState {
    pub open: bool,
    pub kind: SessionKindChoice,
    pub local_available: bool,
    pub powershell_available: bool,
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

impl NewSessionModalState {
    pub fn open_local(&mut self, default_cwd: Option<&str>) {
        self.open = true;
        if let Some(c) = default_cwd
            && self.cwd.trim().is_empty()
        {
            self.cwd = c.to_string();
        }
        self.kind = if self.local_available {
            SessionKindChoice::LocalShell
        } else if self.powershell_available {
            SessionKindChoice::SystemPowerShell
        } else {
            SessionKindChoice::Ssh
        };
        self.error = None;
    }

    pub fn reset_secrets(&mut self) {
        self.password.clear();
        self.passphrase.clear();
        self.error = None;
    }

    pub fn show(&mut self, ctx: &egui::Context, p: &UiPalette) -> Option<NewSessionRequest> {
        if !self.open {
            return None;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.open = false;
            self.reset_secrets();
            return None;
        }

        let mut result = None;
        let mut close = false;
        let sr = ctx.screen_rect();
        let mod_w = (sr.width() - 32.0).clamp(340.0, 460.0);
        let mod_h = (sr.height() - 36.0).clamp(300.0, 440.0);

        egui::Window::new("New session")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([mod_w, mod_h])
            .frame(
                Frame::window(&ctx.style())
                    .fill(p.bg32())
                    .stroke(Stroke::new(1.0_f32, p.mute32()))
                    .corner_radius(CornerRadius::same(0))
                    .inner_margin(Margin::same(20)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("oxidite-new-session-scroll")
                    .max_height((mod_h - 44.0).max(240.0))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("New session")
                                .strong()
                                .size(19.0)
                                .color(p.fg32()),
                        );
                        ui.add_space(10.0);

                        ui.add_enabled_ui(self.local_available, |ui| {
                            ui.radio_value(
                                &mut self.kind,
                                SessionKindChoice::LocalShell,
                                RichText::new("Shell on gateway").color(p.fg32()),
                            );
                        });
                        if self.powershell_available {
                            ui.radio_value(
                                &mut self.kind,
                                SessionKindChoice::SystemPowerShell,
                                RichText::new("System PowerShell").color(p.fg32()),
                            );
                        }

                        if matches!(
                            self.kind,
                            SessionKindChoice::LocalShell | SessionKindChoice::SystemPowerShell
                        ) {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("Folder on gateway (optional)")
                                    .strong()
                                    .size(13.0)
                                    .color(p.fg32()),
                            );
                            ui.add(
                                TextEdit::singleline(&mut self.cwd)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("Leave blank for home folder"),
                            );
                            ui.add_space(6.0);
                            ui.checkbox(
                                &mut self.create_worktree,
                                "Create isolated Git worktree branch first",
                            );
                            if self.create_worktree {
                                ui.add(
                                    TextEdit::singleline(&mut self.worktree_branch)
                                        .desired_width(f32::INFINITY)
                                        .hint_text("feat/task-name"),
                                );
                            }
                        }

                        ui.add_space(6.0);
                        ui.radio_value(
                            &mut self.kind,
                            SessionKindChoice::Ssh,
                            RichText::new("Connect over SSH").color(p.fg32()),
                        );

                        if self.kind == SessionKindChoice::Ssh {
                            ui.add_space(6.0);
                            egui::Grid::new("ssh-modal-grid")
                                .num_columns(2)
                                .spacing([12.0, 8.0])
                                .show(ui, |ui| {
                                    ui.label("Host:");
                                    ui.add(
                                        TextEdit::singleline(&mut self.host)
                                            .desired_width(280.0)
                                            .hint_text("192.168.1.20 or host"),
                                    );
                                    ui.end_row();

                                    ui.label("Port:");
                                    ui.add(
                                        TextEdit::singleline(&mut self.port_text)
                                            .desired_width(80.0),
                                    );
                                    ui.end_row();

                                    ui.label("User:");
                                    ui.add(
                                        TextEdit::singleline(&mut self.user)
                                            .desired_width(280.0)
                                            .hint_text("ubuntu"),
                                    );
                                    ui.end_row();

                                    ui.label("Login:");
                                    ui.horizontal(|ui| {
                                        ui.selectable_value(
                                            &mut self.auth_choice,
                                            SshAuthChoice::Password,
                                            "Password",
                                        );
                                        ui.selectable_value(
                                            &mut self.auth_choice,
                                            SshAuthChoice::PublicKey,
                                            "SSH key",
                                        );
                                        ui.selectable_value(
                                            &mut self.auth_choice,
                                            SshAuthChoice::Interactive,
                                            "Interactive (2FA)",
                                        );
                                    });
                                    ui.end_row();

                                    match self.auth_choice {
                                        SshAuthChoice::Password => {
                                            ui.label("Password:");
                                            ui.add(
                                                TextEdit::singleline(&mut self.password)
                                                    .desired_width(280.0)
                                                    .password(true),
                                            );
                                            ui.end_row();
                                        }
                                        SshAuthChoice::PublicKey => {
                                            ui.label("Key path:");
                                            ui.add(
                                                TextEdit::singleline(&mut self.key_path)
                                                    .desired_width(280.0),
                                            );
                                            ui.end_row();
                                            ui.label("Passphrase:");
                                            ui.add(
                                                TextEdit::singleline(&mut self.passphrase)
                                                    .desired_width(280.0)
                                                    .password(true),
                                            );
                                            ui.end_row();
                                        }
                                        SshAuthChoice::Interactive => {}
                                    }

                                    ui.label("Tmux:");
                                    ui.checkbox(
                                        &mut self.use_tmux,
                                        "Keep shell alive if connection drops",
                                    );
                                    ui.end_row();
                                });
                        }

                        if let Some(ref err) = self.error {
                            ui.add_space(8.0);
                            ui.label(RichText::new(err).color(p.delbar32()));
                        }

                        ui.add_space(14.0);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let start_btn = egui::Button::new(
                                RichText::new("Start session").strong().color(p.bg32()),
                            )
                            .fill(p.fg32());
                            if ui.add(start_btn).clicked() {
                                match self.kind {
                                    SessionKindChoice::LocalShell
                                    | SessionKindChoice::SystemPowerShell => {
                                        let is_ps =
                                            self.kind == SessionKindChoice::SystemPowerShell;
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
                                        let label = cwd_opt
                                            .as_deref()
                                            .and_then(|c| {
                                                c.rsplit(['/', '\\'])
                                                    .find(|seg| !seg.is_empty())
                                                    .map(str::to_string)
                                            })
                                            .unwrap_or_else(|| {
                                                if is_ps {
                                                    "powershell".to_string()
                                                } else {
                                                    "shell".to_string()
                                                }
                                            });
                                        result = Some(NewSessionRequest {
                                            backend: BackendSpec::LocalPty {
                                                shell: is_ps
                                                    .then(|| "SystemPowerShell".to_string()),
                                                cwd: cwd_opt,
                                            },
                                            label,
                                            worktree_branch: wt,
                                        });
                                        close = true;
                                    }
                                    SessionKindChoice::Ssh => {
                                        let host = self.host.trim();
                                        let user = self.user.trim();
                                        let port =
                                            self.port_text.trim().parse::<u16>().unwrap_or(0);
                                        if host.is_empty() || user.is_empty() || port == 0 {
                                            self.error = Some(
                                                "Enter valid host, port, and user.".to_string(),
                                            );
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
                                            });
                                            close = true;
                                        }
                                    }
                                }
                            }
                            if ui.button("Cancel").clicked() {
                                close = true;
                            }
                        });
                    });
            });

        if close {
            self.open = false;
            self.reset_secrets();
        }
        result
    }
}
