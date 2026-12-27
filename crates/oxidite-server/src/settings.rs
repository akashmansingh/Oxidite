//! User-editable terminal, theme, interaction, and rendering settings persisted on the gateway.

use crate::{AppState, security};
use axum::{
    Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode, header},
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSettings {
    pub theme: String,
    pub sync_with_os: bool,
    pub dim_inactive_panes: bool,
    pub font_family: String,
    pub font_weight: String,
    pub font_size: u16,
    pub line_height: f32,
    pub show_ligatures: bool,
    pub cursor_style: String,
    pub cursor_blink: bool,
    pub gpu_rendering: bool,
    pub tab_width_mode: String,
    pub tab_spacing: u16,
    pub new_tab_position: String,
    pub tab_position: String,
    pub global_hotkey: String,
    pub quake_edge: String,
    pub window_backdrop: bool,
    pub always_show_tabs: bool,
    pub use_active_title: bool,
    pub pane_animations: bool,
    pub trim_paste_whitespace: bool,
    pub auto_copy_selection: bool,
    pub word_delimiters: String,
    pub snap_to_grid: bool,
    pub ctrl_scroll_zoom: bool,
    pub detect_urls: bool,
    pub right_click_paste: bool,
    pub show_project_banner: bool,
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            theme: "onyx".to_string(),
            sync_with_os: false,
            dim_inactive_panes: false,
            font_family: "JetBrains Mono".to_string(),
            font_weight: "normal".to_string(),
            font_size: 14,
            line_height: 1.2,
            show_ligatures: false,
            cursor_style: "block".to_string(),
            cursor_blink: true,
            gpu_rendering: true,
            tab_width_mode: "equal".to_string(),
            tab_spacing: 6,
            new_tab_position: "afterLast".to_string(),
            tab_position: "top".to_string(),
            global_hotkey: String::new(),
            quake_edge: "off".to_string(),
            window_backdrop: false,
            always_show_tabs: true,
            use_active_title: true,
            pane_animations: true,
            trim_paste_whitespace: true,
            auto_copy_selection: false,
            word_delimiters: "/\\()\"'-.,:;<>~!@#$%^&*|+=[]{}~?|".to_string(),
            snap_to_grid: true,
            ctrl_scroll_zoom: true,
            detect_urls: true,
            right_click_paste: false,
            show_project_banner: false,
        }
    }
}

/// Built-in palettes, shipped community schemes, and `user-*` Base16 files that only the
/// desktop app can see.
fn is_known_theme(id: &str) -> bool {
    const BUILT_IN: [&str; 12] = [
        "onyx",
        "verdigris",
        "cuprite",
        "patina",
        "dracula",
        "gruvbox-dark",
        "nord",
        "one-dark",
        "solarized-dark",
        "solarized-light",
        "high-contrast-dark",
        "high-contrast-light",
    ];
    let is_user_file = id.len() <= 64
        && id.strip_prefix("user-").is_some_and(|rest| {
            !rest.is_empty()
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
    BUILT_IN.contains(&id)
        || is_user_file
        || oxidite_theme::catalog::catalog().iter().any(|s| s.id == id)
}

impl UserSettings {
    pub fn sanitized(mut self) -> Self {
        if !is_known_theme(&self.theme) {
            self.theme = "onyx".to_string();
        }
        self.font_size = self.font_size.clamp(10, 28);
        if !matches!(
            self.font_family.as_str(),
            "JetBrains Mono" | "Cascadia Code" | "Fira Code" | "Hack" | "monospace"
        ) {
            self.font_family = "JetBrains Mono".to_string();
        }
        if !matches!(self.font_weight.as_str(), "normal" | "500" | "bold") {
            self.font_weight = "normal".to_string();
        }
        if !self.line_height.is_finite() {
            self.line_height = 1.2;
        }
        self.line_height = self.line_height.clamp(1.0, 2.0);
        if !matches!(self.cursor_style.as_str(), "block" | "underline" | "bar") {
            self.cursor_style = "block".to_string();
        }
        if !matches!(self.tab_width_mode.as_str(), "equal" | "title" | "compact") {
            self.tab_width_mode = "equal".to_string();
        }
        if !matches!(self.new_tab_position.as_str(), "afterLast" | "afterCurrent") {
            self.new_tab_position = "afterLast".to_string();
        }
        self.tab_spacing = self.tab_spacing.clamp(2, 16);
        if !["top", "bottom", "left", "right"].contains(&self.tab_position.as_str()) {
            self.tab_position = "top".to_string();
        }
        if ![
            "",
            "control+Backquote",
            "alt+Backquote",
            "control+alt+Space",
            "F12",
        ]
        .contains(&self.global_hotkey.as_str())
        {
            self.global_hotkey = String::new();
        }
        if !["off", "top", "bottom", "left", "right"].contains(&self.quake_edge.as_str()) {
            self.quake_edge = "off".to_string();
        }
        // Safe Unicode scalar boundary truncation (never panics on multi-byte UTF-8)
        if self.word_delimiters.chars().count() > 128 {
            self.word_delimiters = self.word_delimiters.chars().take(128).collect();
        }
        self
    }
}

fn settings_file_path_for_user(user_id: &str) -> PathBuf {
    if let Ok(p) = std::env::var("OXIDITE_SETTINGS_PATH")
        && !p.trim().is_empty()
    {
        return PathBuf::from(p.trim());
    }
    let filename = if user_id == "admin" || user_id.is_empty() {
        "settings.json".to_string()
    } else {
        let safe: String = user_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .take(48)
            .collect();
        if safe.is_empty() {
            "settings.json".to_string()
        } else {
            format!("settings-{safe}.json")
        }
    };
    if let Some(dir) = std::env::var_os("OXIDITE_DATA_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir).join(filename);
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"))
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join(".oxidite").join(filename);
    }
    PathBuf::from(format!("oxidite_{filename}"))
}

async fn authorize(
    state: &AppState,
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
) -> Result<String, StatusCode> {
    let rl_key = security::rate_limit_key_for_peer(peer, headers, "settings");
    if !state
        .rate_limiter
        .check_limit(&rl_key, 120, Duration::from_secs(60))
    {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    let auth_header = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok());
    let token = match auth_header.and_then(|h| h.strip_prefix("Bearer ")) {
        Some(t) => t.trim(),
        None => return Err(StatusCode::UNAUTHORIZED),
    };
    if let Ok(principal) = state.devices.authenticate(token).await {
        Ok(principal.user_id)
    } else if let Some(uid) = state.auth.validate_token(token) {
        Ok(uid)
    } else if security::is_master_token(token, &state.token) {
        Ok("admin".to_string())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

pub async fn get_settings_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
) -> Result<Json<UserSettings>, StatusCode> {
    let user = authorize(&state, peer.map(|c| c.0), &headers).await?;
    let path = settings_file_path_for_user(&user);
    let loaded = tokio::task::spawn_blocking(move || match std::fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str::<UserSettings>(&raw)
            .unwrap_or_default()
            .sanitized(),
        Err(_) => UserSettings::default(),
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(loaded))
}

pub async fn put_settings_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(payload): Json<UserSettings>,
) -> Result<Json<UserSettings>, StatusCode> {
    let user = authorize(&state, peer.map(|c| c.0), &headers).await?;
    let clean = payload.sanitized();
    let path = settings_file_path_for_user(&user);
    let to_write = clean.clone();
    tokio::task::spawn_blocking(move || {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(&to_write)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        // Atomic write via sibling temp file + rename to prevent corrupt settings on crash/race.
        let tmp_name = format!(
            ".{}.{}.tmp",
            path.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("settings.json"),
            uuid::Uuid::new_v4()
        );
        let tmp_path = path.with_file_name(tmp_name);
        std::fs::write(&tmp_path, body)?;
        if let Err(err) = std::fs::rename(&tmp_path, &path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok::<(), std::io::Error>(())
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(clean))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_bounds_invalid_enums_and_multibyte_utf8() {
        let s = UserSettings {
            theme: "unknown".into(),
            font_family: "Comic Sans".into(),
            font_weight: "900".into(),
            font_size: 99,
            line_height: f32::NAN,
            cursor_style: "star".into(),
            tab_width_mode: "giant".into(),
            new_tab_position: "somewhere".into(),
            tab_spacing: 0,
            word_delimiters: "語".repeat(200),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(s.theme, "onyx");
        assert_eq!(s.font_family, "JetBrains Mono");
        assert_eq!(s.font_weight, "normal");
        assert_eq!(s.font_size, 28);
        assert!((s.line_height - 1.2).abs() < f32::EPSILON);
        assert_eq!(s.cursor_style, "block");
        assert_eq!(s.tab_width_mode, "equal");
        assert_eq!(s.new_tab_position, "afterLast");
        assert_eq!(s.tab_spacing, 2);
        assert_eq!(s.word_delimiters.chars().count(), 128);

        let clamped = UserSettings {
            line_height: 9.5,
            ..Default::default()
        }
        .sanitized();
        assert!((clamped.line_height - 2.0).abs() < f32::EPSILON);
    }

    #[test]
    fn keeps_community_and_user_themes() {
        for (theme, kept) in [
            ("base16-nord", true),
            ("user-mine", true),
            ("nord", true),
            ("user-../x", false),
            ("nope", false),
        ] {
            let s = UserSettings {
                theme: theme.into(),
                ..Default::default()
            }
            .sanitized();
            assert_eq!(s.theme == theme, kept, "{theme}");
        }
    }
}
