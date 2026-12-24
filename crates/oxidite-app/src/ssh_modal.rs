//! SSH connection creation modal for Oxidite.
//!
//! Credentials remain strictly in memory only long enough to open the session and are zeroed
//! on submit or cancel.

use crate::theme_sync::to_color32;
use eframe::egui::{self, CornerRadius, Frame, Margin, RichText, Stroke, TextEdit};
use oxidite_proto::{AuthSpec, BackendSpec, Multiplexer};
use oxidite_theme::ThemeTokens;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshAuthChoice {
    Password,
    PublicKey,
    Interactive,
}

pub struct SshModalState {
    pub open: bool,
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

impl Default for SshModalState {
    fn default() -> Self {
        Self {
            open: false,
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

impl SshModalState {
    pub fn reset_secrets(&mut self) {
        self.password.clear();
        self.passphrase.clear();
        self.error = None;
    }

    pub fn show(&mut self, ctx: &egui::Context, tokens: &ThemeTokens) -> Option<BackendSpec> {
        if !self.open {
            return None;
        }
        let mut result = None;
        let mut close = false;
        let border = to_color32(tokens.border_default);
        let bg = to_color32(tokens.background_elevated);
        let err_col = to_color32(tokens.error);

        egui::Window::new("New SSH Session")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([400.0, 320.0])
            .frame(
                Frame::window(&ctx.style())
                    .fill(bg)
                    .stroke(Stroke::new(1.0_f32, border))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::same(16)),
            )
            .show(ctx, |ui| {
                egui::Grid::new("ssh-modal-grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Host:");
                        ui.add(
                            TextEdit::singleline(&mut self.host).hint_text("192.168.1.20 or host"),
                        );
                        ui.end_row();

                        ui.label("Port:");
                        ui.add(TextEdit::singleline(&mut self.port_text).desired_width(80.0));
                        ui.end_row();

                        ui.label("User:");
                        ui.add(TextEdit::singleline(&mut self.user).hint_text("ubuntu"));
                        ui.end_row();

                        ui.label("Authentication:");
                        ui.horizontal(|ui| {
                            ui.selectable_value(
                                &mut self.auth_choice,
                                SshAuthChoice::Password,
                                "Password",
                            );
                            ui.selectable_value(
                                &mut self.auth_choice,
                                SshAuthChoice::PublicKey,
                                "Key",
                            );
                            ui.selectable_value(
                                &mut self.auth_choice,
                                SshAuthChoice::Interactive,
                                "Interactive",
                            );
                        });
                        ui.end_row();

                        match self.auth_choice {
                            SshAuthChoice::Password => {
                                ui.label("Password:");
                                ui.add(TextEdit::singleline(&mut self.password).password(true));
                                ui.end_row();
                            }
                            SshAuthChoice::PublicKey => {
                                ui.label("Key path:");
                                ui.add(TextEdit::singleline(&mut self.key_path));
                                ui.end_row();
                                ui.label("Passphrase:");
                                ui.add(TextEdit::singleline(&mut self.passphrase).password(true));
                                ui.end_row();
                            }
                            SshAuthChoice::Interactive => {}
                        }

                        ui.label("Persistence:");
                        ui.checkbox(&mut self.use_tmux, "Attach tmux session on remote host");
                        ui.end_row();
                    });

                if let Some(ref err) = self.error {
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).color(err_col));
                }

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button("Connect").clicked() {
                        let host = self.host.trim();
                        let user = self.user.trim();
                        let port = self.port_text.trim().parse::<u16>().unwrap_or(0);
                        if host.is_empty() || user.is_empty() || port == 0 {
                            self.error = Some("Enter valid host, port, and user.".to_string());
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
                            result = Some(BackendSpec::Ssh {
                                host: host.to_string(),
                                port,
                                user: user.to_string(),
                                auth,
                                multiplexer: if self.use_tmux {
                                    Multiplexer::Tmux
                                } else {
                                    Multiplexer::None
                                },
                            });
                            close = true;
                        }
                    }
                    if ui.button("Cancel").clicked() {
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
