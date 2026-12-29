//! Theme synchronization and OS font loading for Oxidite.
//!
//! Translates the 12 UI palettes (`web_themes::UiPalette`) and `oxidite-theme`
//! tokens into `egui` colors and visuals, resolving VT 16/256/truecolor cells identically.

use crate::keymap::KeymapOverrides;
use crate::web_themes::{self, UiPalette};
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke, Vec2,
};
use oxidite_client::UserSettingsDto;
use oxidite_theme::{Rgb, Theme};
use oxidite_vt::grid::Color as VtColor;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DesktopPrefs {
    pub theme_name: String,
    pub sync_with_os: bool,
    pub dim_inactive_panes: bool,
    pub new_tab_position: String,
    pub tab_position: String,
    pub global_hotkey: String,
    pub quake_edge: String,
    pub window_backdrop: bool,
    pub always_show_tabs: bool,
    pub use_active_title: bool,
    pub tab_width_mode: String,
    pub tab_spacing: u16,
    pub pane_animations: bool,
    pub font_family: String,
    pub font_weight: String,
    pub font_size: f32,
    pub line_height: f32,
    pub show_ligatures: bool,
    pub cursor_style: String,
    pub cursor_blink: bool,
    pub gpu_rendering: bool,
    pub auto_copy_selection: bool,
    pub trim_paste_whitespace: bool,
    pub word_delimiters: String,
    pub snap_to_grid: bool,
    pub ctrl_scroll_zoom: bool,
    pub detect_urls: bool,
    pub right_click_paste: bool,
    pub show_project_banner: bool,
    /// Key bindings that differ from the defaults. Local only: not part of the gateway copy.
    pub keymap: KeymapOverrides,
    /// How long an unfinished multi-chord shortcut waits for its next key.
    pub chord_timeout_ms: u64,
    // Everything below is local only, like the keymap.
    pub trim_block_selection: bool,
    /// `plain`, `html`, `rtf` or `both`.
    pub copy_formats: String,
    /// `system` or `direct`.
    pub ime_mode: String,
    /// `window` or `attach`.
    pub new_instance: String,
    /// `en`, `es`, `fr` or `de`; read at launch.
    pub language: String,
    /// `strip`, `mru` or `traditional`.
    pub tab_switcher: String,
    pub focus_follows_mouse: bool,
    pub scroll_opacity: bool,
    /// Background opacity in percent.
    pub window_opacity: u8,
    pub search_url: String,
    pub color_selection_keys: bool,
    pub warn_close_multiple: bool,
    pub warn_large_paste: bool,
    /// `bracketed`, `always` or `never`.
    pub warn_paste_newlines: String,
    /// Shell profile id for new tabs; empty follows the gateway's default.
    pub default_profile: String,
    /// `restore` or `default`.
    pub on_start: String,
    /// Window size in terminal cells at launch; 0 keeps the usual size.
    pub launch_cols: u16,
    pub launch_rows: u16,
    /// `default`, `maximized` or `fullscreen`.
    pub launch_mode: String,
    /// `x,y` of the window at launch; empty lets the system decide.
    pub launch_position: String,
    /// Hide the window to the system tray instead of closing when dismissed.
    pub minimize_to_tray: bool,
}

impl Default for DesktopPrefs {
    fn default() -> Self {
        Self {
            theme_name: "onyx".to_string(),
            sync_with_os: false,
            dim_inactive_panes: false,
            new_tab_position: "afterLast".to_string(),
            tab_position: "top".to_string(),
            global_hotkey: String::new(),
            quake_edge: "off".to_string(),
            window_backdrop: false,
            always_show_tabs: true,
            use_active_title: true,
            tab_width_mode: "equal".to_string(),
            tab_spacing: 6,
            pane_animations: true,
            font_family: "JetBrains Mono".to_string(),
            font_weight: "normal".to_string(),
            font_size: 14.0,
            line_height: 1.2,
            show_ligatures: false,
            cursor_style: "block".to_string(),
            cursor_blink: true,
            gpu_rendering: true,
            auto_copy_selection: false,
            trim_paste_whitespace: true,
            word_delimiters: "/\\()\"'-.,:;<>~!@#$%^&*|+=[]{}~?|".to_string(),
            snap_to_grid: true,
            ctrl_scroll_zoom: true,
            detect_urls: true,
            right_click_paste: false,
            show_project_banner: false,
            keymap: KeymapOverrides::new(),
            chord_timeout_ms: 1500,
            trim_block_selection: true,
            copy_formats: "plain".to_string(),
            ime_mode: "system".to_string(),
            new_instance: "window".to_string(),
            language: "en".to_string(),
            tab_switcher: "strip".to_string(),
            focus_follows_mouse: false,
            scroll_opacity: false,
            window_opacity: 100,
            search_url: "https://www.bing.com/search?q=%22%s%22".to_string(),
            color_selection_keys: false,
            warn_close_multiple: true,
            warn_large_paste: true,
            warn_paste_newlines: "bracketed".to_string(),
            default_profile: String::new(),
            on_start: "restore".to_string(),
            launch_cols: 0,
            launch_rows: 0,
            launch_mode: "default".to_string(),
            launch_position: String::new(),
            minimize_to_tray: false,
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

    /// The window must be created see-through for any of these to show.
    #[must_use]
    pub fn wants_transparency(&self, backdrop_supported: bool) -> bool {
        (backdrop_supported && self.window_backdrop)
            || self.scroll_opacity
            || self.window_opacity < 100
    }

    #[must_use]
    pub fn launch_point(&self) -> Option<[f32; 2]> {
        let (x, y) = self.launch_position.split_once(',')?;
        let parse = |v: &str| v.trim().parse::<i16>().ok().map(f32::from);
        Some([parse(x)?, parse(y)?])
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
        self.theme_name = web_themes::palette_by_id(&self.theme_name).id.to_string();
        if !self.font_size.is_finite() {
            self.font_size = 14.0;
        }
        self.font_size = self.font_size.clamp(10.0, 28.0);
        if !self.line_height.is_finite() {
            self.line_height = 1.2;
        }
        self.line_height = self.line_height.clamp(1.0, 2.0);
        self.tab_spacing = self.tab_spacing.clamp(2, 16);
        self.chord_timeout_ms = self.chord_timeout_ms.clamp(300, 10_000);
        self.window_opacity = self.window_opacity.clamp(30, 100);
        if self.launch_cols != 0 {
            self.launch_cols = self.launch_cols.clamp(40, 500);
        }
        if self.launch_rows != 0 {
            self.launch_rows = self.launch_rows.clamp(10, 200);
        }
        self
    }

    #[must_use]
    pub fn palette(&self) -> &'static UiPalette {
        web_themes::palette_by_id(&self.theme_name)
    }

    #[must_use]
    pub fn to_server_dto(&self) -> UserSettingsDto {
        UserSettingsDto {
            theme: web_themes::palette_by_id(&self.theme_name).id.to_string(),
            sync_with_os: self.sync_with_os,
            dim_inactive_panes: self.dim_inactive_panes,
            font_family: self.font_family.clone(),
            font_weight: self.font_weight.clone(),
            font_size: self.font_size.round() as u16,
            line_height: self.line_height,
            show_ligatures: self.show_ligatures,
            cursor_style: self.cursor_style.clone(),
            cursor_blink: self.cursor_blink,
            gpu_rendering: self.gpu_rendering,
            tab_width_mode: self.tab_width_mode.clone(),
            tab_spacing: self.tab_spacing,
            new_tab_position: self.new_tab_position.clone(),
            tab_position: self.tab_position.clone(),
            global_hotkey: self.global_hotkey.clone(),
            quake_edge: self.quake_edge.clone(),
            window_backdrop: self.window_backdrop,
            always_show_tabs: self.always_show_tabs,
            use_active_title: self.use_active_title,
            pane_animations: self.pane_animations,
            trim_paste_whitespace: self.trim_paste_whitespace,
            auto_copy_selection: self.auto_copy_selection,
            word_delimiters: self.word_delimiters.clone(),
            snap_to_grid: self.snap_to_grid,
            ctrl_scroll_zoom: self.ctrl_scroll_zoom,
            detect_urls: self.detect_urls,
            right_click_paste: self.right_click_paste,
            show_project_banner: self.show_project_banner,
        }
    }

    pub fn apply_server_dto(&mut self, dto: &UserSettingsDto) {
        self.theme_name = web_themes::palette_by_id(&dto.theme).id.to_string();
        self.sync_with_os = dto.sync_with_os;
        self.dim_inactive_panes = dto.dim_inactive_panes;
        self.font_family = dto.font_family.clone();
        self.font_weight = dto.font_weight.clone();
        self.font_size = f32::from(dto.font_size);
        self.line_height = dto.line_height;
        self.show_ligatures = dto.show_ligatures;
        self.cursor_style = dto.cursor_style.clone();
        self.cursor_blink = dto.cursor_blink;
        self.gpu_rendering = dto.gpu_rendering;
        self.tab_width_mode = dto.tab_width_mode.clone();
        self.tab_spacing = dto.tab_spacing;
        self.new_tab_position = dto.new_tab_position.clone();
        self.tab_position = dto.tab_position.clone();
        self.global_hotkey = dto.global_hotkey.clone();
        self.quake_edge = dto.quake_edge.clone();
        self.window_backdrop = dto.window_backdrop;
        self.always_show_tabs = dto.always_show_tabs;
        self.use_active_title = dto.use_active_title;
        self.pane_animations = dto.pane_animations;
        self.trim_paste_whitespace = dto.trim_paste_whitespace;
        self.auto_copy_selection = dto.auto_copy_selection;
        self.word_delimiters = dto.word_delimiters.clone();
        self.snap_to_grid = dto.snap_to_grid;
        self.ctrl_scroll_zoom = dto.ctrl_scroll_zoom;
        self.detect_urls = dto.detect_urls;
        self.right_click_paste = dto.right_click_paste;
        self.show_project_banner = dto.show_project_banner;
        *self = self.clone().sanitized();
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

#[cfg(target_os = "linux")]
fn fc_match_font(pattern: &str) -> Option<Vec<u8>> {
    let out = std::process::Command::new("fc-match")
        .args(["--format=%{file}", pattern])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path.is_empty() {
        return None;
    }
    let lower = path.to_ascii_lowercase();
    if !(lower.ends_with(".ttf") || lower.ends_with(".otf") || lower.ends_with(".ttc")) {
        return None;
    }
    std::fs::read(path).ok()
}

/// Returns a bold proportional `FontId` backed by `"ui-bold"` (falling back to regular proportional).
#[must_use]
pub fn font_bold(size: f32) -> egui::FontId {
    egui::FontId::new(size, FontFamily::Name(Arc::from("ui-bold")))
}

#[cfg(target_os = "linux")]
fn linux_fallback_regular() -> Option<Vec<u8>> {
    fc_match_font("Bricolage Grotesque:style=Medium")
        .or_else(|| fc_match_font("Bricolage Grotesque"))
        .or_else(|| fc_match_font("Inter"))
        .or_else(|| fc_match_font("Ubuntu"))
        .or_else(|| fc_match_font("Cantarell"))
        .or_else(|| fc_match_font("sans-serif:style=Regular"))
}

#[cfg(not(target_os = "linux"))]
fn linux_fallback_regular() -> Option<Vec<u8>> {
    None
}

#[cfg(target_os = "linux")]
fn linux_fallback_bold() -> Option<Vec<u8>> {
    fc_match_font("Bricolage Grotesque:style=Bold")
        .or_else(|| fc_match_font("Inter:style=Bold"))
        .or_else(|| fc_match_font("Ubuntu:style=Bold"))
        .or_else(|| fc_match_font("Cantarell:style=Bold"))
        .or_else(|| fc_match_font("sans-serif:style=Bold"))
        .or_else(|| fc_match_font("sans-serif:style=SemiBold"))
        .or_else(|| fc_match_font("DejaVu Sans:style=Bold"))
}

#[cfg(not(target_os = "linux"))]
fn linux_fallback_bold() -> Option<Vec<u8>> {
    None
}

#[cfg(target_os = "linux")]
fn linux_fallback_mono() -> Option<Vec<u8>> {
    fc_match_font("JetBrains Mono")
        .or_else(|| fc_match_font("Cascadia Mono"))
        .or_else(|| fc_match_font("Fira Code"))
        .or_else(|| fc_match_font("DejaVu Sans Mono"))
        .or_else(|| fc_match_font("Ubuntu Mono"))
        .or_else(|| fc_match_font("Liberation Mono"))
        .or_else(|| fc_match_font("monospace:style=Regular"))
        .or_else(|| fc_match_font("Sometype Mono"))
}

#[cfg(target_os = "linux")]
fn linux_symbol_fallbacks() -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for pat in [
        ":charset=2190 21c4 251c 2500",
        "DejaVu Sans Mono",
        "DejaVu Sans",
        "Noto Sans Symbols",
        "Noto Sans Symbols2",
        "Symbola",
    ] {
        let Some(p_out) = std::process::Command::new("fc-match")
            .args(["--format=%{file}", pat])
            .output()
            .ok()
        else {
            continue;
        };
        if !p_out.status.success() {
            continue;
        }
        let path = String::from_utf8_lossy(&p_out.stdout).trim().to_string();
        let lower = path.to_ascii_lowercase();
        if (lower.ends_with(".ttf") || lower.ends_with(".otf") || lower.ends_with(".ttc"))
            && seen.insert(path.clone())
            && let Ok(bytes) = std::fs::read(&path)
        {
            out.push(bytes);
        }
    }
    out
}

#[cfg(not(target_os = "linux"))]
fn linux_symbol_fallbacks() -> Vec<Vec<u8>> {
    Vec::new()
}

#[cfg(not(target_os = "linux"))]
fn linux_fallback_mono() -> Option<Vec<u8>> {
    None
}

/// Loads crisp platform UI and monospace fonts when available, keeping `egui` defaults as fallback.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let regular = first_readable(&[
        r"C:\Windows\Fonts\segoeui.ttf",
        "/System/Library/Fonts/SFNS.ttf",
        "/usr/share/fonts/truetype/bricolage-grotesque/BricolageGrotesque-Medium.ttf",
        "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
        "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ])
    .or_else(linux_fallback_regular);

    let bold = first_readable(&[
        r"C:\Windows\Fonts\segoeuib.ttf",
        r"C:\Windows\Fonts\seguisb.ttf",
        "/System/Library/Fonts/SFNS.ttf",
        "/usr/share/fonts/truetype/bricolage-grotesque/BricolageGrotesque-Bold.ttf",
        "/usr/share/fonts/truetype/inter/Inter-Bold.ttf",
        "/usr/share/fonts/opentype/inter/Inter-Bold.otf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-B.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    ])
    .or_else(linux_fallback_bold);

    let mono = first_readable(&[
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
        "/System/Library/Fonts/SFNSMono.ttf",
        "/System/Library/Fonts/Menlo.ttc",
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf",
        "/usr/share/fonts/truetype/cascadia-code/CascadiaMono.ttf",
        "/usr/share/fonts/truetype/fira-code/FiraCode-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/ubuntu/UbuntuMono-R.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
        "/usr/share/fonts/truetype/sometype-mono/SometypeMono-Regular.ttf",
    ])
    .or_else(linux_fallback_mono);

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
    let mut bold_chain = Vec::new();
    if let Some(bytes) = bold {
        fonts.font_data.insert(
            "oxidite-ui-bold".into(),
            Arc::new(FontData::from_owned(bytes)),
        );
        bold_chain.push("oxidite-ui-bold".to_owned());
    }
    if let Some(prop_list) = fonts.families.get(&FontFamily::Proportional) {
        for f in prop_list {
            bold_chain.push(f.clone());
        }
    }
    fonts
        .families
        .insert(FontFamily::Name(Arc::from("ui-bold")), bold_chain);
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

    // Append broad-Unicode & symbol fallback fonts so arrows (←→↑↓⇄), box drawing (├─└─),
    // and geometric glyphs never render as missing-glyph boxes in Markdown or blocks.
    let mut sym_fonts: Vec<Vec<u8>> = Vec::new();
    for path in [
        r"C:\Windows\Fonts\seguisym.ttf",
        r"C:\Windows\Fonts\seguiemj.ttf",
        r"C:\Windows\Fonts\consola.ttf",
        "/System/Library/Fonts/Apple Symbols.ttf",
        "/System/Library/Fonts/Menlo.ttc",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansSymbols2-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansSymbols-Regular.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            sym_fonts.push(bytes);
        }
    }
    sym_fonts.extend(linux_symbol_fallbacks());

    let ui_bold_key = FontFamily::Name(Arc::from("ui-bold"));
    for (idx, bytes) in sym_fonts.into_iter().enumerate() {
        let name = format!("oxidite-sym-{idx}");
        fonts
            .font_data
            .insert(name.clone(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push(name.clone());
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .push(name.clone());
        fonts
            .families
            .entry(ui_bold_key.clone())
            .or_default()
            .push(name);
    }

    ctx.set_fonts(fonts);
}

/// Applies the UI palette to `egui` visuals cleanly.
pub fn apply_web_palette_visuals(ctx: &egui::Context, p: &UiPalette) {
    let mut v = if p.is_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    let bg = p.bg32();
    let bg2 = p.bg2_32();
    let bg3 = p.bg3_32();
    let line = p.line32();
    let fg = p.fg32();
    let mute = p.mute32();
    let acc = p.acc32();
    let sel = to_color32(p.selection_bg);

    v.panel_fill = bg;
    v.window_fill = bg;
    v.extreme_bg_color = bg2;
    v.faint_bg_color = bg3;
    v.override_text_color = Some(fg);
    v.selection.bg_fill = sel;
    v.selection.stroke = Stroke::new(1.0_f32, acc);
    v.hyperlink_color = p.acc2_32();
    v.window_corner_radius = CornerRadius::same(6);
    v.menu_corner_radius = CornerRadius::same(6);
    v.window_stroke = Stroke::new(1.0_f32, line);
    v.window_shadow = egui::Shadow::NONE;
    v.popup_shadow = egui::Shadow::NONE;

    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = CornerRadius::same(5);
    }

    v.widgets.noninteractive.bg_fill = bg2;
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, mute);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, line);

    v.widgets.inactive.bg_fill = bg2;
    v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, line);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, fg);

    v.widgets.hovered.bg_fill = bg3;
    v.widgets.hovered.weak_bg_fill = bg3;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, mute);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, fg);

    v.widgets.active.bg_fill = UiPalette::mix(p.acc, p.bg3, 0.22);
    v.widgets.active.weak_bg_fill = bg3;
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, acc);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, fg);

    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.interaction.tooltip_delay = 0.25;
        s.spacing.item_spacing = Vec2::new(6.0, 4.0);
        s.spacing.button_padding = Vec2::new(11.0, 5.0);
        s.spacing.scroll.bar_width = 4.0;
        s.spacing.scroll.floating_width = 2.0;
        s.spacing.scroll.floating_allocated_width = 0.0;
        s.spacing.scroll.floating = true;
        s.spacing.scroll.handle_min_length = 24.0;
        s.spacing.scroll.foreground_color = true;
        s.text_styles.insert(
            egui::TextStyle::Body,
            egui::FontId::new(13.5, FontFamily::Proportional),
        );
        s.text_styles.insert(
            egui::TextStyle::Button,
            egui::FontId::new(12.5, FontFamily::Proportional),
        );
        s.text_styles.insert(
            egui::TextStyle::Small,
            egui::FontId::new(11.5, FontFamily::Proportional),
        );
        s.text_styles
            .insert(egui::TextStyle::Heading, font_bold(16.0));
        s.text_styles.insert(
            egui::TextStyle::Monospace,
            egui::FontId::new(12.5, FontFamily::Monospace),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_256_color_cube_and_grayscale() {
        let theme = web_themes::palette_by_id("onyx").to_oxidite_theme();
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

    #[test]
    fn onyx_default_matches_web_css() {
        let prefs = DesktopPrefs::default();
        assert_eq!(prefs.theme_name, "onyx");
        assert_eq!(prefs.palette().acc32(), Color32::from_rgb(0x5b, 0x8c, 0xff));
    }

    #[test]
    fn old_preferences_load_and_the_keymap_round_trips() {
        let old: DesktopPrefs = serde_json::from_str(r#"{"theme_name":"nord"}"#).unwrap();
        assert!(old.keymap.is_empty() && old.chord_timeout_ms == 1500);
        let mut prefs = old;
        prefs
            .keymap
            .insert("new_tab".into(), vec!["Ctrl+A C".into()]);
        prefs.chord_timeout_ms = 1;
        let json = serde_json::to_string(&prefs).unwrap();
        let back: DesktopPrefs = serde_json::from_str(&json).unwrap();
        assert_eq!(back.keymap, prefs.keymap);
        assert_eq!(back.sanitized().chord_timeout_ms, 300);
    }
}
