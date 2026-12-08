//! User-editable terminal, theme, interaction, and rendering settings persisted on the gateway.

use crate::AppState;
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSettings {
    pub theme: String,
    pub font_size: u16,
    pub cursor_style: String,
    pub cursor_blink: bool,
    pub gpu_rendering: bool,
    pub tab_width_mode: String,
    pub tab_spacing: u16,
    pub trim_paste_whitespace: bool,
    pub auto_copy_selection: bool,
    pub word_delimiters: String,
    pub snap_to_grid: bool,
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            theme: "onyx".to_string(),
            font_size: 14,
            cursor_style: "block".to_string(),
            cursor_blink: true,
            gpu_rendering: true,
            tab_width_mode: "equal".to_string(),
            tab_spacing: 6,
            trim_paste_whitespace: true,
            auto_copy_selection: false,
            word_delimiters: "/\\()\"'-.,:;<>~!@#$%^&*|+=[]{}~?|".to_string(),
            snap_to_grid: true,
        }
    }
}

impl UserSettings {
    pub fn sanitized(mut self) -> Self {
        if !matches!(
            self.theme.as_str(),
            "onyx" | "verdigris" | "cuprite" | "patina"
        ) {
            self.theme = "onyx".to_string();
        }
        self.font_size = self.font_size.clamp(10, 28);
        if !matches!(self.cursor_style.as_str(), "block" | "underline" | "bar") {
            self.cursor_style = "block".to_string();
        }
        if !matches!(self.tab_width_mode.as_str(), "equal" | "title" | "compact") {
            self.tab_width_mode = "equal".to_string();
        }
        self.tab_spacing = self.tab_spacing.clamp(2, 16);
        if self.word_delimiters.len() > 128 {
            self.word_delimiters.truncate(128);
        }
        self
    }
}

fn settings_file_path() -> PathBuf {
    if let Ok(p) = std::env::var("OXIDITE_SETTINGS_PATH")
        && !p.trim().is_empty()
    {
        return PathBuf::from(p.trim());
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"))
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join(".oxidite").join("settings.json");
    }
    PathBuf::from("oxidite_settings.json")
}

async fn authorize(state: &AppState, headers: &HeaderMap) -> Result<String, StatusCode> {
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
    } else if crate::security::is_master_token(token, &state.token) {
        Ok("admin".to_string())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

pub async fn get_settings_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<UserSettings>, StatusCode> {
    let _user = authorize(&state, &headers).await?;
    let path = settings_file_path();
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
    headers: HeaderMap,
    Json(payload): Json<UserSettings>,
) -> Result<Json<UserSettings>, StatusCode> {
    let _user = authorize(&state, &headers).await?;
    let clean = payload.sanitized();
    let path = settings_file_path();
    let to_write = clean.clone();
    tokio::task::spawn_blocking(move || {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(&to_write)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(&path, body)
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
    fn sanitizes_bounds_and_invalid_enums() {
        let s = UserSettings {
            theme: "unknown".into(),
            font_size: 99,
            cursor_style: "star".into(),
            tab_width_mode: "giant".into(),
            tab_spacing: 0,
            ..Default::default()
        }
        .sanitized();
        assert_eq!(s.theme, "onyx");
        assert_eq!(s.font_size, 28);
        assert_eq!(s.cursor_style, "block");
        assert_eq!(s.tab_width_mode, "equal");
        assert_eq!(s.tab_spacing, 2);
    }
}
