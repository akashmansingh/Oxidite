//! Theme synchronization and OS font loading for Oxidite.
//!
//! Translates `oxidite-theme` palettes and semantic tokens into `egui` colors and visuals, and
//! resolves VT 16/256/truecolor cell colors consistently across every theme.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke, Vec2,
};
use oxidite_client::UserSettingsDto;
use oxidite_theme::{Rgb, Theme, ThemeTokens};
use oxidite_vt::grid::Color as VtColor;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopPrefs {
    pub theme_name: String,
    pub font_size: f32,
    pub line_height: f32,
    pub dim_inactive_panes: bool,
    pub always_show_tabs: bool,
    pub use_active_title: bool,
    pub auto_copy_selection: bool,
    pub trim_paste_whitespace: bool,
    pub ctrl_scroll_zoom: bool,
}

impl Default for DesktopPrefs {
    fn default() -> Self {
        Self {
            theme_name: "pitch-black".to_string(),
            font_size: 14.0,
            line_height: 1.2,
            dim_inactive_panes: true,
            always_show_tabs: true,
            use_active_title: true,
            auto_copy_selection: false,
            trim_paste_whitespace: true,
            ctrl_scroll_zoom: true,
        }
    }
}

impl DesktopPrefs {
    pub fn load_from_disk() -> Self {
        let path = prefs_file_path();
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    pub fn save_to_disk(&self) {
        let path = prefs_file_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }

    #[must_use]
    pub fn sanitized(mut self) -> Self {
        if Theme::preset_by_name(&self.theme_name).is_none() {
            self.theme_name = "pitch-black".to_string();
        }
        if !self.font_size.is_finite() {
            self.font_size = 14.0;
        }
        self.font_size = self.font_size.clamp(10.0, 28.0);
        if !self.line_height.is_finite() {
            self.line_height = 1.2;
        }
        self.line_height = self.line_height.clamp(1.0, 1.8);
        self
    }

    #[must_use]
    pub fn to_server_dto(&self) -> UserSettingsDto {
        let server_theme = match self.theme_name.as_str() {
            "pitch-black" => "high-contrast-dark",
            "bright-white" => "high-contrast-light",
            "default-dark" => "onyx",
            "dracula" | "gruvbox-dark" | "nord" | "one-dark" | "solarized-dark"
            | "solarized-light" => self.theme_name.as_str(),
            _ => "onyx",
        };
        UserSettingsDto {
            theme: server_theme.to_string(),
            dim_inactive_panes: self.dim_inactive_panes,
            font_size: self.font_size.round() as u16,
            line_height: self.line_height,
            always_show_tabs: self.always_show_tabs,
            use_active_title: self.use_active_title,
            trim_paste_whitespace: self.trim_paste_whitespace,
            auto_copy_selection: self.auto_copy_selection,
            ctrl_scroll_zoom: self.ctrl_scroll_zoom,
            ..Default::default()
        }
    }
}

fn prefs_file_path() -> PathBuf {
    crate::gateway::oxidite_data_dir().join("desktop_prefs.json")
}

#[must_use]
pub fn to_color32(c: Rgb) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}

#[must_use]
pub fn is_dark_theme(theme: &Theme) -> bool {
    let bg = theme.background;
    // Perceived luminance (BT.709) < 0.5 => dark surface
    let lum = 0.2126 * f32::from(bg.r) + 0.7152 * f32::from(bg.g) + 0.0722 * f32::from(bg.b);
    lum < 128.0
}

#[must_use]
pub fn resolve_vt_color(color: VtColor, default: Rgb, theme: &Theme) -> Color32 {
    match color {
        VtColor::Default => to_color32(default),
        VtColor::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        VtColor::Indexed(idx) => {
            if let Some(&ansi) = theme.ansi.get(usize::from(idx)) {
                return to_color32(ansi);
            }
            if idx < 232 {
                let c = idx - 16;
                let r_i = c / 36;
                let g_i = (c % 36) / 6;
                let b_i = c % 6;
                let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                Color32::from_rgb(level(r_i), level(g_i), level(b_i))
            } else {
                let gray = 8 + (idx - 232) * 10;
                Color32::from_rgb(gray, gray, gray)
            }
        }
    }
}

fn first_readable(paths: &[&str]) -> Option<Vec<u8>> {
    paths.iter().find_map(|p| std::fs::read(p).ok())
}

/// Loads crisp platform UI and monospace fonts when available, keeping `egui` defaults as fallback.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let regular = first_readable(&[
        r"C:\Windows\Fonts\segoeui.ttf",
        "/System/Library/Fonts/SFNS.ttf",
        "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
        "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ]);
    let mono = first_readable(&[
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
        "/System/Library/Fonts/SFNSMono.ttf",
        "/System/Library/Fonts/Menlo.ttc",
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ]);

    if let Some(bytes) = regular {
        fonts
            .font_data
            .insert("oxidite-ui".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "oxidite-ui".into());
    }
    if let Some(bytes) = mono {
        fonts
            .font_data
            .insert("oxidite-mono".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "oxidite-mono".into());
    }

    ctx.set_fonts(fonts);
}

/// Applies the active `oxidite-theme` tokens to `egui`'s chrome visuals.
pub fn apply_theme_visuals(ctx: &egui::Context, theme: &Theme, tokens: &ThemeTokens) {
    let dark = is_dark_theme(theme);
    let mut v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    let bg_primary = to_color32(tokens.background_primary);
    let bg_secondary = to_color32(tokens.background_secondary);
    let bg_tertiary = to_color32(tokens.background_tertiary);
    let bg_elevated = to_color32(tokens.background_elevated);
    let fg_primary = to_color32(tokens.foreground_primary);
    let fg_secondary = to_color32(tokens.foreground_secondary);
    let border = to_color32(tokens.border_default);
    let active_border = to_color32(tokens.border_active);
    let hover_bg = to_color32(tokens.hover_background);
    let selection_bg = to_color32(tokens.selection_background);
    let accent = to_color32(tokens.accent_primary);

    v.panel_fill = bg_primary;
    v.window_fill = bg_elevated;
    v.extreme_bg_color = bg_secondary;
    v.faint_bg_color = bg_tertiary;
    v.override_text_color = Some(fg_primary);
    v.selection.bg_fill = selection_bg;
    v.selection.stroke = Stroke::new(1.0_f32, active_border);
    v.hyperlink_color = accent;
    v.window_corner_radius = CornerRadius::same(6);
    v.menu_corner_radius = CornerRadius::same(5);
    v.window_stroke = Stroke::new(1.0_f32, border);
    v.window_shadow = egui::Shadow::NONE;
    v.popup_shadow = egui::Shadow::NONE;

    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = CornerRadius::same(4);
    }

    v.widgets.noninteractive.bg_fill = bg_secondary;
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, fg_secondary);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, border);

    v.widgets.inactive.bg_fill = bg_tertiary;
    v.widgets.inactive.weak_bg_fill = bg_tertiary;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, border);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, fg_primary);

    v.widgets.hovered.bg_fill = hover_bg;
    v.widgets.hovered.weak_bg_fill = hover_bg;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, active_border);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, fg_primary);

    v.widgets.active.bg_fill = selection_bg;
    v.widgets.active.weak_bg_fill = selection_bg;
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, accent);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, fg_primary);

    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(6.0, 4.0);
        s.spacing.button_padding = Vec2::new(8.0, 4.0);
        s.spacing.scroll.bar_width = 7.0;
        s.spacing.scroll.floating = true;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_256_color_cube_and_grayscale() {
        let theme = Theme::pitch_black();
        assert_eq!(
            resolve_vt_color(VtColor::Indexed(196), theme.foreground, &theme),
            Color32::from_rgb(255, 0, 0)
        );
        assert_eq!(
            resolve_vt_color(VtColor::Indexed(232), theme.foreground, &theme),
            Color32::from_rgb(8, 8, 8)
        );
        assert_eq!(
            resolve_vt_color(VtColor::Indexed(255), theme.foreground, &theme),
            Color32::from_rgb(238, 238, 238)
        );
    }
}
