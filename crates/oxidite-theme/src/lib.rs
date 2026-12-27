//! Color themes, RGB representation, and palette presets.

pub mod base16;
pub mod catalog;

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

/// Error occurring when parsing an RGB color from a hex string.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ParseRgbError {
    /// The string length is invalid for a hex color (expected 6 or 7 characters).
    #[error("invalid hex color length (expected 6 or 7 characters, got {0})")]
    InvalidLength(usize),
    /// Hex byte parsing failed for one of the color channels.
    #[error("failed to parse hex channel in color '{0}'")]
    InvalidHex(String),
}

/// Error occurring when deserializing or validating a theme from TOML.
#[derive(Debug, Error)]
pub enum ThemeError {
    /// Failed to parse the TOML string.
    #[error("failed to parse theme TOML: {0}")]
    TomlParse(#[from] toml::de::Error),
    /// Required color field is missing.
    #[error("missing required color field in theme: {0}")]
    MissingField(&'static str),
    /// An ANSI color list was provided with a length other than 16.
    #[error("invalid ANSI palette size (expected 16 colors, got {0})")]
    InvalidAnsiCount(usize),
}

/// 8-bit RGB color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rgb {
    /// Red color component (0–255).
    pub r: u8,
    /// Green color component (0–255).
    pub g: u8,
    /// Blue color component (0–255).
    pub b: u8,
}

impl Rgb {
    /// Creates an RGB color from 8-bit channels.
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Converts to a normalized RGBA float array with the specified alpha.
    #[must_use]
    pub fn to_rgba_array(self, alpha: f32) -> [f32; 4] {
        [
            f32::from(self.r) / 255.0,
            f32::from(self.g) / 255.0,
            f32::from(self.b) / 255.0,
            alpha,
        ]
    }

    /// Parses an RGB color from a hex string (e.g. `"#RRGGBB"` or `"RRGGBB"`).
    pub fn from_hex(s: &str) -> Result<Self, ParseRgbError> {
        let clean = s.trim();
        let hex = clean.strip_prefix('#').unwrap_or(clean);
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(if hex.chars().count() == 6 {
                ParseRgbError::InvalidHex(clean.to_string())
            } else {
                ParseRgbError::InvalidLength(clean.len())
            });
        }

        let r = u8::from_str_radix(&hex[0..2], 16)
            .map_err(|_| ParseRgbError::InvalidHex(clean.to_string()))?;
        let g = u8::from_str_radix(&hex[2..4], 16)
            .map_err(|_| ParseRgbError::InvalidHex(clean.to_string()))?;
        let b = u8::from_str_radix(&hex[4..6], 16)
            .map_err(|_| ParseRgbError::InvalidHex(clean.to_string()))?;

        Ok(Self::new(r, g, b))
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

impl FromStr for Rgb {
    type Err = ParseRgbError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_hex(s)
    }
}

impl Serialize for Rgb {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Self::from_str(&s).map_err(serde::de::Error::custom)
    }
}

/// Named theme palette with foreground, background, cursor, selection, and 16 ANSI colors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Theme {
    /// Human-readable theme name.
    pub name: String,
    /// Default text foreground color.
    pub foreground: Rgb,
    /// Default window background color.
    pub background: Rgb,
    /// Cursor color.
    pub cursor: Rgb,
    /// Selection highlight background color.
    pub selection_bg: Rgb,
    /// Standard 16 ANSI colors (8 normal, 8 bright).
    pub ansi: [Rgb; 16],
}

/// Semantic colors shared by every application surface.
///
/// UI components consume this palette instead of defining theme-specific colors of
/// their own. Terminal ANSI colors remain available through [`Theme::ansi`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeTokens {
    /// Main application and terminal canvas surface.
    pub background_primary: Rgb,
    /// Navigation and secondary panel surface.
    pub background_secondary: Rgb,
    /// Header and inactive surface.
    pub background_tertiary: Rgb,
    /// Menus and elevated surfaces.
    pub background_elevated: Rgb,
    /// Main UI text.
    pub foreground_primary: Rgb,
    /// Supporting UI text.
    pub foreground_secondary: Rgb,
    /// Low emphasis UI text.
    pub foreground_muted: Rgb,
    /// Standard panel border.
    pub border_default: Rgb,
    /// Subtle separators.
    pub border_subtle: Rgb,
    /// Focused border.
    pub border_active: Rgb,
    /// Main interaction accent.
    pub accent_primary: Rgb,
    /// Secondary interaction accent.
    pub accent_secondary: Rgb,
    /// Success state.
    pub success: Rgb,
    /// Warning state.
    pub warning: Rgb,
    /// Error state.
    pub error: Rgb,
    /// Informational state.
    pub info: Rgb,
    /// Text selection surface.
    pub selection_background: Rgb,
    /// Hovered row surface.
    pub hover_background: Rgb,
    /// Keyboard focus surface.
    pub focus_background: Rgb,
    /// Terminal canvas.
    pub terminal_background: Rgb,
    /// Terminal default foreground.
    pub terminal_foreground: Rgb,
    /// Terminal cursor.
    pub terminal_cursor: Rgb,
    /// Terminal selection.
    pub terminal_selection: Rgb,
    /// Added line surface.
    pub diff_added_background: Rgb,
    /// Removed line surface.
    pub diff_removed_background: Rgb,
    /// Added line text.
    pub diff_added_foreground: Rgb,
    /// Removed line text.
    pub diff_removed_foreground: Rgb,
}

impl ThemeTokens {
    /// Converts a token to normalized RGBA for the renderer.
    #[must_use]
    pub fn rgba(self, color: Rgb) -> [f32; 4] {
        color.to_rgba_array(1.0)
    }

    /// Converts a token to glyphon text color.
    #[cfg(feature = "glyphon")]
    #[must_use]
    pub fn glyphon(self, color: Rgb) -> glyphon::Color {
        glyphon::Color::rgb(color.r, color.g, color.b)
    }
}

impl Default for ThemeTokens {
    fn default() -> Self {
        Theme::pitch_black().tokens()
    }
}

#[derive(Debug, Clone, Deserialize)]
struct ThemeFile {
    name: Option<String>,
    colors: Option<ColorsTable>,
    foreground: Option<Rgb>,
    background: Option<Rgb>,
    cursor: Option<Rgb>,
    selection_bg: Option<Rgb>,
    ansi: Option<AnsiColorsInput>,
}

#[derive(Debug, Clone, Deserialize)]
struct ColorsTable {
    foreground: Option<Rgb>,
    background: Option<Rgb>,
    cursor: Option<Rgb>,
    selection_bg: Option<Rgb>,
    ansi: Option<AnsiColorsInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum AnsiColorsInput {
    List(Vec<Rgb>),
    Named(NamedAnsiTable),
}

#[derive(Debug, Clone, Deserialize, Default)]
struct NamedAnsiTable {
    black: Option<Rgb>,
    red: Option<Rgb>,
    green: Option<Rgb>,
    yellow: Option<Rgb>,
    blue: Option<Rgb>,
    magenta: Option<Rgb>,
    cyan: Option<Rgb>,
    white: Option<Rgb>,
    bright_black: Option<Rgb>,
    bright_red: Option<Rgb>,
    bright_green: Option<Rgb>,
    bright_yellow: Option<Rgb>,
    bright_blue: Option<Rgb>,
    bright_magenta: Option<Rgb>,
    bright_cyan: Option<Rgb>,
    bright_white: Option<Rgb>,
}

impl Theme {
    /// Derives one complete semantic UI palette from this terminal theme.
    #[must_use]
    pub fn tokens(&self) -> ThemeTokens {
        let mix = |a: Rgb, b: Rgb, amount: u16| {
            let channel = |x: u8, y: u8| {
                u8::try_from((u16::from(x) * (255 - amount) + u16::from(y) * amount) / 255)
                    .unwrap_or(u8::MAX)
            };
            Rgb::new(channel(a.r, b.r), channel(a.g, b.g), channel(a.b, b.b))
        };
        let toward = |color: Rgb, target: Rgb, amount: u16| mix(color, target, amount);
        let is_light = self.is_light();
        let neutral = if is_light {
            Rgb::new(0, 0, 0)
        } else {
            Rgb::new(255, 255, 255)
        };
        let tint = |amount| toward(self.background, neutral, amount);
        let secondary_text = toward(
            self.foreground,
            self.background,
            if is_light { 80 } else { 74 },
        );
        let muted_text = toward(
            self.foreground,
            self.background,
            if is_light { 125 } else { 132 },
        );
        let border = toward(
            self.background,
            self.foreground,
            if is_light { 64 } else { 48 },
        );
        let added = self.ansi[2];
        let removed = self.ansi[1];
        ThemeTokens {
            background_primary: self.background,
            background_secondary: tint(13),
            background_tertiary: tint(24),
            background_elevated: tint(36),
            foreground_primary: self.foreground,
            foreground_secondary: secondary_text,
            foreground_muted: muted_text,
            border_default: border,
            border_subtle: toward(self.background, border, 128),
            border_active: self.ansi[4],
            accent_primary: self.ansi[6],
            accent_secondary: self.ansi[4],
            success: self.ansi[2],
            warning: self.ansi[3],
            error: self.ansi[1],
            info: self.ansi[4],
            selection_background: self.selection_bg,
            hover_background: tint(if is_light { 14 } else { 28 }),
            focus_background: tint(if is_light { 23 } else { 42 }),
            terminal_background: self.background,
            terminal_foreground: self.foreground,
            terminal_cursor: self.cursor,
            terminal_selection: self.selection_bg,
            diff_added_background: toward(self.background, added, 34),
            diff_removed_background: toward(self.background, removed, 34),
            diff_added_foreground: if is_light {
                self.ansi[2]
            } else {
                self.ansi[10]
            },
            diff_removed_foreground: if is_light { self.ansi[1] } else { self.ansi[9] },
        }
    }

    /// Parses a `Theme` from a TOML string representation.
    pub fn from_toml(content: &str) -> Result<Self, ThemeError> {
        let file: ThemeFile = toml::from_str(content)?;
        let name = file.name.unwrap_or_else(|| "custom".to_string());

        let (fg, bg, cursor, sel_bg, ansi_input) = if let Some(colors) = file.colors {
            (
                colors.foreground.or(file.foreground),
                colors.background.or(file.background),
                colors.cursor.or(file.cursor),
                colors.selection_bg.or(file.selection_bg),
                colors.ansi.or(file.ansi),
            )
        } else {
            (
                file.foreground,
                file.background,
                file.cursor,
                file.selection_bg,
                file.ansi,
            )
        };

        let default_theme = Self::default_dark();

        let foreground = fg.unwrap_or(default_theme.foreground);
        let background = bg.unwrap_or(default_theme.background);
        let cursor = cursor.unwrap_or(default_theme.cursor);
        let selection_bg = sel_bg.unwrap_or(default_theme.selection_bg);

        let ansi = match ansi_input {
            Some(AnsiColorsInput::List(list)) => {
                if list.len() != 16 {
                    return Err(ThemeError::InvalidAnsiCount(list.len()));
                }
                let mut arr = [Rgb::default(); 16];
                arr.copy_from_slice(&list);
                arr
            }
            Some(AnsiColorsInput::Named(table)) => {
                let d = default_theme.ansi;
                [
                    table.black.unwrap_or(d[0]),
                    table.red.unwrap_or(d[1]),
                    table.green.unwrap_or(d[2]),
                    table.yellow.unwrap_or(d[3]),
                    table.blue.unwrap_or(d[4]),
                    table.magenta.unwrap_or(d[5]),
                    table.cyan.unwrap_or(d[6]),
                    table.white.unwrap_or(d[7]),
                    table.bright_black.unwrap_or(d[8]),
                    table.bright_red.unwrap_or(d[9]),
                    table.bright_green.unwrap_or(d[10]),
                    table.bright_yellow.unwrap_or(d[11]),
                    table.bright_blue.unwrap_or(d[12]),
                    table.bright_magenta.unwrap_or(d[13]),
                    table.bright_cyan.unwrap_or(d[14]),
                    table.bright_white.unwrap_or(d[15]),
                ]
            }
            None => default_theme.ansi,
        };

        Ok(Self {
            name,
            foreground,
            background,
            cursor,
            selection_bg,
            ansi,
        })
    }

    /// Serializes the theme to a formatted TOML string.
    pub fn to_toml_string(&self) -> Result<String, toml::ser::Error> {
        toml::to_string_pretty(self)
    }

    /// Converts the theme's 16 ANSI colors into float RGBA arrays for renderer draw passes.
    #[must_use]
    pub fn to_f32_palette(&self) -> [[f32; 4]; 16] {
        let mut palette = [[0.0; 4]; 16];
        for (i, rgb) in self.ansi.iter().enumerate() {
            palette[i] = rgb.to_rgba_array(1.0);
        }
        palette
    }

    /// Returns whether this theme is considered a light theme based on background luminance.
    #[must_use]
    pub fn is_light(&self) -> bool {
        let r = f32::from(self.background.r);
        let g = f32::from(self.background.g);
        let b = f32::from(self.background.b);
        (0.299 * r + 0.587 * g + 0.114 * b) > 130.0
    }

    /// Background color for the terminal window as an RGBA array.
    #[must_use]
    pub fn bg_color(&self) -> [f32; 4] {
        self.background.to_rgba_array(1.0)
    }

    /// Background color for UI panels (sidebar, changes panel, diff view).
    #[must_use]
    pub fn panel_bg_color(&self) -> [f32; 4] {
        if self.is_light() {
            let r = (f32::from(self.background.r) * 0.94) / 255.0;
            let g = (f32::from(self.background.g) * 0.94) / 255.0;
            let b = (f32::from(self.background.b) * 0.94) / 255.0;
            [r, g, b, 0.98]
        } else {
            let r = ((f32::from(self.background.r) + 8.0).min(255.0)) / 255.0;
            let g = ((f32::from(self.background.g) + 9.0).min(255.0)) / 255.0;
            let b = ((f32::from(self.background.b) + 12.0).min(255.0)) / 255.0;
            [r, g, b, 0.98]
        }
    }

    /// Background color for header bars (tab ribbon, diff header, changes header).
    #[must_use]
    pub fn header_bg_color(&self) -> [f32; 4] {
        if self.is_light() {
            let r = (f32::from(self.background.r) * 0.90) / 255.0;
            let g = (f32::from(self.background.g) * 0.90) / 255.0;
            let b = (f32::from(self.background.b) * 0.90) / 255.0;
            [r, g, b, 1.0]
        } else {
            let r = ((f32::from(self.background.r) + 4.0).min(255.0)) / 255.0;
            let g = ((f32::from(self.background.g) + 5.0).min(255.0)) / 255.0;
            let b = ((f32::from(self.background.b) + 7.0).min(255.0)) / 255.0;
            [r, g, b, 1.0]
        }
    }

    /// Border line color between panels.
    #[must_use]
    pub fn border_color(&self) -> [f32; 4] {
        if self.is_light() {
            [0.72, 0.75, 0.78, 1.0]
        } else {
            [0.12, 0.14, 0.19, 1.0]
        }
    }

    /// Text primary color for UI labels.
    #[cfg(feature = "glyphon")]
    #[must_use]
    pub fn text_primary(&self) -> glyphon::Color {
        glyphon::Color::rgb(self.foreground.r, self.foreground.g, self.foreground.b)
    }

    /// Text muted color for secondary UI labels.
    #[cfg(feature = "glyphon")]
    #[must_use]
    pub fn text_muted(&self) -> glyphon::Color {
        if self.is_light() {
            glyphon::Color::rgb(110, 120, 135)
        } else {
            glyphon::Color::rgb(140, 150, 170)
        }
    }

    /// Built-in default dark theme: pitch black retro phosphor aesthetic.
    #[must_use]
    pub fn default_dark() -> Self {
        let ansi = [
            Rgb::new(0x12, 0x14, 0x1a), // 0 black
            Rgb::new(0xff, 0x33, 0x66), // 1 red (arcade neon red)
            Rgb::new(0x00, 0xff, 0x88), // 2 green (phosphor CRT green)
            Rgb::new(0xff, 0xd0, 0x00), // 3 yellow (arcade amber)
            Rgb::new(0x38, 0x98, 0xff), // 4 blue (electric cyber blue)
            Rgb::new(0xd9, 0x46, 0xef), // 5 magenta (neon cyberpunk magenta)
            Rgb::new(0x00, 0xf0, 0xff), // 6 cyan (electric neon cyan)
            Rgb::new(0xe2, 0xe8, 0xf0), // 7 white (phosphor white)
            Rgb::new(0x47, 0x55, 0x69), // 8 bright black
            Rgb::new(0xff, 0x55, 0x88), // 9 bright red
            Rgb::new(0x38, 0xef, 0x7d), // 10 bright green
            Rgb::new(0xff, 0xe0, 0x66), // 11 bright yellow
            Rgb::new(0x60, 0xa5, 0xfa), // 12 bright blue
            Rgb::new(0xfa, 0x58, 0xb6), // 13 bright magenta
            Rgb::new(0x38, 0xbd, 0xf8), // 14 bright cyan
            Rgb::new(0xff, 0xff, 0xff), // 15 bright white
        ];
        Self {
            name: "default-dark".to_string(),
            foreground: ansi[7],
            background: Rgb::new(0x00, 0x00, 0x00), // Pure Pitch Black
            cursor: Rgb::new(0x00, 0xff, 0x88),     // Retro neon phosphor cursor
            selection_bg: Rgb::new(0x1a, 0x24, 0x38), // High-contrast retro deep indigo
            ansi,
        }
    }

    /// Built-in Dracula preset theme.
    #[must_use]
    pub fn dracula() -> Self {
        Self {
            name: "dracula".to_string(),
            foreground: Rgb::new(0xf8, 0xf8, 0xf2),
            background: Rgb::new(0x28, 0x2a, 0x36),
            cursor: Rgb::new(0xf8, 0xf8, 0xf2),
            selection_bg: Rgb::new(0x44, 0x47, 0x5a),
            ansi: [
                Rgb::new(0x21, 0x22, 0x2c), // 0 black
                Rgb::new(0xff, 0x55, 0x55), // 1 red
                Rgb::new(0x50, 0xfa, 0x7b), // 2 green
                Rgb::new(0xf1, 0xfa, 0x8c), // 3 yellow
                Rgb::new(0xbd, 0x93, 0xf9), // 4 blue
                Rgb::new(0xff, 0x79, 0xc6), // 5 magenta
                Rgb::new(0x8b, 0xe9, 0xfd), // 6 cyan
                Rgb::new(0xf8, 0xf8, 0xf2), // 7 white
                Rgb::new(0x62, 0x72, 0xa4), // 8 bright black
                Rgb::new(0xff, 0x6e, 0x6e), // 9 bright red
                Rgb::new(0x69, 0xff, 0x94), // 10 bright green
                Rgb::new(0xff, 0xff, 0xa5), // 11 bright yellow
                Rgb::new(0xd6, 0xac, 0xff), // 12 bright blue
                Rgb::new(0xff, 0x92, 0xdf), // 13 bright magenta
                Rgb::new(0xa4, 0xff, 0xff), // 14 bright cyan
                Rgb::new(0xff, 0xff, 0xff), // 15 bright white
            ],
        }
    }

    /// Built-in Solarized Dark preset theme.
    #[must_use]
    pub fn solarized_dark() -> Self {
        Self {
            name: "solarized-dark".to_string(),
            foreground: Rgb::new(0x83, 0x94, 0x96),
            background: Rgb::new(0x00, 0x2b, 0x36),
            cursor: Rgb::new(0x83, 0x94, 0x96),
            selection_bg: Rgb::new(0x07, 0x36, 0x42),
            ansi: [
                Rgb::new(0x07, 0x36, 0x42), // 0 black
                Rgb::new(0xdc, 0x32, 0x2f), // 1 red
                Rgb::new(0x85, 0x99, 0x00), // 2 green
                Rgb::new(0xb5, 0x89, 0x00), // 3 yellow
                Rgb::new(0x26, 0x8b, 0xd2), // 4 blue
                Rgb::new(0xd3, 0x36, 0x82), // 5 magenta
                Rgb::new(0x2a, 0xa1, 0x98), // 6 cyan
                Rgb::new(0xee, 0xe8, 0xd5), // 7 white
                Rgb::new(0x00, 0x2b, 0x36), // 8 bright black
                Rgb::new(0xcb, 0x4b, 0x16), // 9 bright red
                Rgb::new(0x58, 0x6e, 0x75), // 10 bright green
                Rgb::new(0x65, 0x7b, 0x83), // 11 bright yellow
                Rgb::new(0x83, 0x94, 0x96), // 12 bright blue
                Rgb::new(0x6c, 0x71, 0xc4), // 13 bright magenta
                Rgb::new(0x93, 0xa1, 0xa1), // 14 bright cyan
                Rgb::new(0xfd, 0xf6, 0xe3), // 15 bright white
            ],
        }
    }

    /// Built-in Solarized Light preset theme.
    #[must_use]
    pub fn solarized_light() -> Self {
        Self {
            name: "solarized-light".to_string(),
            foreground: Rgb::new(0x65, 0x7b, 0x83),
            background: Rgb::new(0xfd, 0xf6, 0xe3),
            cursor: Rgb::new(0x65, 0x7b, 0x83),
            selection_bg: Rgb::new(0xee, 0xe8, 0xd5),
            ansi: [
                Rgb::new(0x07, 0x36, 0x42), // 0 black
                Rgb::new(0xdc, 0x32, 0x2f), // 1 red
                Rgb::new(0x85, 0x99, 0x00), // 2 green
                Rgb::new(0xb5, 0x89, 0x00), // 3 yellow
                Rgb::new(0x26, 0x8b, 0xd2), // 4 blue
                Rgb::new(0xd3, 0x36, 0x82), // 5 magenta
                Rgb::new(0x2a, 0xa1, 0x98), // 6 cyan
                Rgb::new(0xee, 0xe8, 0xd5), // 7 white
                Rgb::new(0x00, 0x2b, 0x36), // 8 bright black
                Rgb::new(0xcb, 0x4b, 0x16), // 9 bright red
                Rgb::new(0x58, 0x6e, 0x75), // 10 bright green
                Rgb::new(0x65, 0x7b, 0x83), // 11 bright yellow
                Rgb::new(0x83, 0x94, 0x96), // 12 bright blue
                Rgb::new(0x6c, 0x71, 0xc4), // 13 bright magenta
                Rgb::new(0x93, 0xa1, 0xa1), // 14 bright cyan
                Rgb::new(0xfd, 0xf6, 0xe3), // 15 bright white
            ],
        }
    }

    /// Built-in Gruvbox Dark preset theme.
    #[must_use]
    pub fn gruvbox_dark() -> Self {
        Self {
            name: "gruvbox-dark".to_string(),
            foreground: Rgb::new(0xeb, 0xdb, 0xb2),
            background: Rgb::new(0x28, 0x28, 0x28),
            cursor: Rgb::new(0xeb, 0xdb, 0xb2),
            selection_bg: Rgb::new(0x50, 0x49, 0x45),
            ansi: [
                Rgb::new(0x28, 0x28, 0x28), // 0 black
                Rgb::new(0xcc, 0x24, 0x1d), // 1 red
                Rgb::new(0x98, 0x97, 0x1a), // 2 green
                Rgb::new(0xd7, 0x99, 0x21), // 3 yellow
                Rgb::new(0x45, 0x85, 0x88), // 4 blue
                Rgb::new(0xb1, 0x62, 0x86), // 5 magenta
                Rgb::new(0x68, 0x9d, 0x6a), // 6 cyan
                Rgb::new(0xa8, 0x99, 0x84), // 7 white
                Rgb::new(0x92, 0x83, 0x74), // 8 bright black
                Rgb::new(0xfb, 0x49, 0x34), // 9 bright red
                Rgb::new(0xb8, 0xbb, 0x26), // 10 bright green
                Rgb::new(0xfa, 0xbd, 0x2f), // 11 bright yellow
                Rgb::new(0x83, 0xa5, 0x98), // 12 bright blue
                Rgb::new(0xd3, 0x86, 0x9b), // 13 bright magenta
                Rgb::new(0x8e, 0xc0, 0x7c), // 14 bright cyan
                Rgb::new(0xeb, 0xdb, 0xb2), // 15 bright white
            ],
        }
    }

    /// Built-in Nord preset theme.
    #[must_use]
    pub fn nord() -> Self {
        Self {
            name: "nord".to_string(),
            foreground: Rgb::new(0xd8, 0xde, 0xe9),
            background: Rgb::new(0x2e, 0x34, 0x40),
            cursor: Rgb::new(0xd8, 0xde, 0xe9),
            selection_bg: Rgb::new(0x43, 0x4c, 0x5e),
            ansi: [
                Rgb::new(0x3b, 0x42, 0x52), // 0 black
                Rgb::new(0xbf, 0x61, 0x6a), // 1 red
                Rgb::new(0xa3, 0xbe, 0x8c), // 2 green
                Rgb::new(0xeb, 0xcb, 0x8b), // 3 yellow
                Rgb::new(0x81, 0xa1, 0xc1), // 4 blue
                Rgb::new(0xb4, 0x8e, 0xad), // 5 magenta
                Rgb::new(0x88, 0xc0, 0xd0), // 6 cyan
                Rgb::new(0xe5, 0xe9, 0xf0), // 7 white
                Rgb::new(0x4c, 0x56, 0x6a), // 8 bright black
                Rgb::new(0xbf, 0x61, 0x6a), // 9 bright red
                Rgb::new(0xa3, 0xbe, 0x8c), // 10 bright green
                Rgb::new(0xeb, 0xcb, 0x8b), // 11 bright yellow
                Rgb::new(0x81, 0xa1, 0xc1), // 12 bright blue
                Rgb::new(0xb4, 0x8e, 0xad), // 13 bright magenta
                Rgb::new(0x8f, 0xbc, 0xbb), // 14 bright cyan
                Rgb::new(0xec, 0xef, 0xf4), // 15 bright white
            ],
        }
    }

    /// Built-in One Dark preset theme.
    #[must_use]
    pub fn one_dark() -> Self {
        Self {
            name: "one-dark".to_string(),
            foreground: Rgb::new(0xab, 0xb2, 0xbf),
            background: Rgb::new(0x28, 0x2c, 0x34),
            cursor: Rgb::new(0x52, 0x8b, 0xff),
            selection_bg: Rgb::new(0x3e, 0x44, 0x51),
            ansi: [
                Rgb::new(0x28, 0x2c, 0x34), // 0 black
                Rgb::new(0xe0, 0x6c, 0x75), // 1 red
                Rgb::new(0x98, 0xc3, 0x79), // 2 green
                Rgb::new(0xe5, 0xc0, 0x7b), // 3 yellow
                Rgb::new(0x61, 0xaf, 0xef), // 4 blue
                Rgb::new(0xc6, 0x78, 0xdd), // 5 magenta
                Rgb::new(0x56, 0xb6, 0xc2), // 6 cyan
                Rgb::new(0xab, 0xb2, 0xbf), // 7 white
                Rgb::new(0x5c, 0x63, 0x70), // 8 bright black
                Rgb::new(0xe0, 0x6c, 0x75), // 9 bright red
                Rgb::new(0x98, 0xc3, 0x79), // 10 bright green
                Rgb::new(0xe5, 0xc0, 0x7b), // 11 bright yellow
                Rgb::new(0x61, 0xaf, 0xef), // 12 bright blue
                Rgb::new(0xc6, 0x78, 0xdd), // 13 bright magenta
                Rgb::new(0x56, 0xb6, 0xc2), // 14 bright cyan
                Rgb::new(0xff, 0xff, 0xff), // 15 bright white
            ],
        }
    }

    /// Built-in Bright White daylight preset theme.
    #[must_use]
    pub fn bright_white() -> Self {
        Self {
            name: "bright-white".to_string(),
            foreground: Rgb::new(0x18, 0x1a, 0x20),
            background: Rgb::new(0xff, 0xff, 0xff),
            cursor: Rgb::new(0x0f, 0x17, 0x2a),
            selection_bg: Rgb::new(0xbf, 0xdb, 0xfe),
            ansi: [
                Rgb::new(0x0f, 0x17, 0x2a), // 0 black
                Rgb::new(0xef, 0x44, 0x44), // 1 red
                Rgb::new(0x10, 0xb9, 0x81), // 2 green
                Rgb::new(0xf5, 0x9e, 0x0b), // 3 yellow
                Rgb::new(0x3b, 0x82, 0xf6), // 4 blue
                Rgb::new(0x8b, 0x5c, 0xf6), // 5 magenta
                Rgb::new(0x06, 0xb6, 0xd4), // 6 cyan
                Rgb::new(0x47, 0x55, 0x69), // 7 white
                Rgb::new(0x64, 0x74, 0x8b), // 8 bright black
                Rgb::new(0xdc, 0x26, 0x26), // 9 bright red
                Rgb::new(0x05, 0x96, 0x69), // 10 bright green
                Rgb::new(0xd9, 0x77, 0x06), // 11 bright yellow
                Rgb::new(0x25, 0x63, 0xeb), // 12 bright blue
                Rgb::new(0x7c, 0x3a, 0xed), // 13 bright magenta
                Rgb::new(0x08, 0x91, 0xb2), // 14 bright cyan
                Rgb::new(0x1e, 0x29, 0x3b), // 15 bright dark
            ],
        }
    }

    /// Built-in Vampiric gothic crimson-and-pitch-black preset theme.
    #[must_use]
    pub fn vampiric() -> Self {
        Self {
            name: "vampiric".to_string(),
            foreground: Rgb::new(0xf1, 0xd2, 0xd8),
            background: Rgb::new(0x08, 0x02, 0x04),
            cursor: Rgb::new(0xff, 0x2a, 0x55),
            selection_bg: Rgb::new(0x4a, 0x0e, 0x1c),
            ansi: [
                Rgb::new(0x18, 0x06, 0x0a), // 0 black
                Rgb::new(0xff, 0x2a, 0x4b), // 1 crimson red
                Rgb::new(0x10, 0xb9, 0x81), // 2 green
                Rgb::new(0xf5, 0x9e, 0x0b), // 3 yellow
                Rgb::new(0xa8, 0x55, 0xf7), // 4 purple
                Rgb::new(0xec, 0x48, 0x99), // 5 blood magenta
                Rgb::new(0x06, 0xb6, 0xd4), // 6 cyan
                Rgb::new(0xf1, 0xd2, 0xd8), // 7 pale bone white
                Rgb::new(0x52, 0x1a, 0x24), // 8 bright black
                Rgb::new(0xff, 0x55, 0x77), // 9 bright red
                Rgb::new(0x34, 0xd3, 0x99), // 10 bright green
                Rgb::new(0xfb, 0xbf, 0x24), // 11 bright yellow
                Rgb::new(0xc0, 0x84, 0xfc), // 12 bright purple
                Rgb::new(0xf4, 0x72, 0xb6), // 13 bright magenta
                Rgb::new(0x22, 0xd3, 0xee), // 14 bright cyan
                Rgb::new(0xff, 0xff, 0xff), // 15 bright white
            ],
        }
    }

    /// Built-in Graphite monochromatic slate preset theme.
    #[must_use]
    pub fn graphite() -> Self {
        Self {
            name: "graphite".to_string(),
            foreground: Rgb::new(0xd4, 0xd8, 0xe2),
            background: Rgb::new(0x12, 0x13, 0x16),
            cursor: Rgb::new(0x94, 0xa3, 0xb8),
            selection_bg: Rgb::new(0x27, 0x2a, 0x32),
            ansi: [
                Rgb::new(0x1c, 0x1e, 0x24), // 0 black
                Rgb::new(0xf8, 0x71, 0x71), // 1 red
                Rgb::new(0x4a, 0xde, 0x80), // 2 green
                Rgb::new(0xfb, 0xbf, 0x24), // 3 yellow
                Rgb::new(0x60, 0xa5, 0xfa), // 4 blue
                Rgb::new(0xc0, 0x84, 0xfc), // 5 magenta
                Rgb::new(0x38, 0xbd, 0xf8), // 6 cyan
                Rgb::new(0xe2, 0xe8, 0xf0), // 7 white
                Rgb::new(0x47, 0x55, 0x69), // 8 bright black
                Rgb::new(0xef, 0x44, 0x44), // 9 bright red
                Rgb::new(0x22, 0xc5, 0x5e), // 10 bright green
                Rgb::new(0xf5, 0x9e, 0x0b), // 11 bright yellow
                Rgb::new(0x3b, 0x82, 0xf6), // 12 bright blue
                Rgb::new(0xa8, 0x55, 0xf7), // 13 bright magenta
                Rgb::new(0x06, 0xb6, 0xd4), // 14 bright cyan
                Rgb::new(0xff, 0xff, 0xff), // 15 bright white
            ],
        }
    }

    /// Built-in Sunset twilight neon dusk preset theme.
    #[must_use]
    pub fn sunset() -> Self {
        Self {
            name: "sunset".to_string(),
            foreground: Rgb::new(0xf8, 0xed, 0xf2),
            background: Rgb::new(0x0e, 0x08, 0x18),
            cursor: Rgb::new(0xff, 0x7b, 0x00),
            selection_bg: Rgb::new(0x38, 0x15, 0x3d),
            ansi: [
                Rgb::new(0x1a, 0x10, 0x2a), // 0 black
                Rgb::new(0xff, 0x33, 0x66), // 1 red
                Rgb::new(0x10, 0xb9, 0x81), // 2 green
                Rgb::new(0xff, 0x9e, 0x3b), // 3 sunset orange
                Rgb::new(0x81, 0x8c, 0xf8), // 4 indigo
                Rgb::new(0xf4, 0x3f, 0x5e), // 5 rose
                Rgb::new(0xa8, 0x55, 0xf7), // 6 purple
                Rgb::new(0xf1, 0xf5, 0xf9), // 7 white
                Rgb::new(0x4c, 0x33, 0x66), // 8 bright black
                Rgb::new(0xff, 0x55, 0x88), // 9 bright red
                Rgb::new(0x34, 0xd3, 0x99), // 10 bright green
                Rgb::new(0xff, 0xb7, 0x4d), // 11 bright orange
                Rgb::new(0xa5, 0xb4, 0xfc), // 12 bright indigo
                Rgb::new(0xfb, 0x71, 0x85), // 13 bright rose
                Rgb::new(0xc0, 0x84, 0xfc), // 14 bright purple
                Rgb::new(0xff, 0xff, 0xff), // 15 bright white
            ],
        }
    }

    /// Built-in Cyber Red gaming chassis preset theme.
    #[must_use]
    pub fn cyber_red() -> Self {
        Self {
            name: "cyber-red".to_string(),
            foreground: Rgb::new(0xff, 0xeb, 0xee),
            background: Rgb::new(0x0a, 0x04, 0x04),
            cursor: Rgb::new(0xff, 0x1f, 0x3d),
            selection_bg: Rgb::new(0x42, 0x0c, 0x0c),
            ansi: [
                Rgb::new(0x1a, 0x08, 0x08), // 0 black
                Rgb::new(0xff, 0x1f, 0x3d), // 1 red
                Rgb::new(0x10, 0xb9, 0x81), // 2 green
                Rgb::new(0xff, 0xa0, 0x00), // 3 yellow
                Rgb::new(0x3b, 0x82, 0xf6), // 4 blue
                Rgb::new(0xd9, 0x46, 0xef), // 5 magenta
                Rgb::new(0x06, 0xb6, 0xd4), // 6 cyan
                Rgb::new(0xee, 0xd8, 0xd8), // 7 white
                Rgb::new(0x5c, 0x1e, 0x1e), // 8 bright black
                Rgb::new(0xff, 0x4d, 0x66), // 9 bright red
                Rgb::new(0x34, 0xd3, 0x99), // 10 bright green
                Rgb::new(0xff, 0xb7, 0x4d), // 11 bright yellow
                Rgb::new(0x60, 0xa5, 0xfa), // 12 bright blue
                Rgb::new(0xf4, 0x72, 0xb6), // 13 bright magenta
                Rgb::new(0x22, 0xd3, 0xee), // 14 bright cyan
                Rgb::new(0xff, 0xff, 0xff), // 15 bright white
            ],
        }
    }

    /// Built-in Pitch Black retro phosphor preset theme.
    #[must_use]
    pub fn pitch_black() -> Self {
        let mut t = Self::default_dark();
        t.name = "pitch-black".to_string();
        t
    }

    /// Returns a list of all built-in preset theme names.
    #[must_use]
    pub fn builtin_presets() -> &'static [&'static str] {
        &[
            "default-dark",
            "pitch-black",
            "bright-white",
            "vampiric",
            "graphite",
            "sunset",
            "cyber-red",
            "dracula",
            "solarized-dark",
            "solarized-light",
            "gruvbox-dark",
            "nord",
            "one-dark",
        ]
    }

    /// Looks up a built-in preset theme by its name.
    #[must_use]
    pub fn preset_by_name(name: &str) -> Option<Self> {
        match name {
            "default-dark" => Some(Self::default_dark()),
            "pitch-black" => Some(Self::pitch_black()),
            "bright-white" => Some(Self::bright_white()),
            "vampiric" => Some(Self::vampiric()),
            "graphite" => Some(Self::graphite()),
            "sunset" => Some(Self::sunset()),
            "cyber-red" => Some(Self::cyber_red()),
            "dracula" => Some(Self::dracula()),
            "solarized-dark" => Some(Self::solarized_dark()),
            "solarized-light" => Some(Self::solarized_light()),
            "gruvbox-dark" => Some(Self::gruvbox_dark()),
            "nord" => Some(Self::nord()),
            "one-dark" => Some(Self::one_dark()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semantic_tokens_follow_the_selected_theme() {
        let theme = Theme::dracula();
        let tokens = theme.tokens();

        assert_eq!(tokens.terminal_background, theme.background);
        assert_eq!(tokens.terminal_foreground, theme.foreground);
        assert_eq!(tokens.terminal_cursor, theme.cursor);
        assert_eq!(tokens.terminal_selection, theme.selection_bg);
        assert_eq!(tokens.background_primary, theme.background);
        assert_ne!(
            tokens.background_secondary,
            Theme::pitch_black().tokens().background_secondary
        );
        assert_ne!(tokens.foreground_muted, tokens.foreground_primary);
    }

    #[test]
    fn every_builtin_theme_produces_a_complete_token_set() {
        for name in [
            "default-dark",
            "dracula",
            "solarized-dark",
            "solarized-light",
            "gruvbox-dark",
            "nord",
            "one-dark",
            "bright-white",
            "vampiric",
            "graphite",
            "sunset",
            "pitch-black",
        ] {
            let theme =
                Theme::preset_by_name(name).unwrap_or_else(|| panic!("missing preset {name}"));
            let tokens = theme.tokens();
            assert_eq!(tokens.background_primary, theme.background, "{name}");
            assert_eq!(tokens.terminal_foreground, theme.foreground, "{name}");
            assert_ne!(tokens.border_default, tokens.background_primary, "{name}");
        }
    }

    #[test]
    fn rgb_from_hex_valid_and_invalid() {
        assert_eq!(Rgb::from_hex("#ffffff"), Ok(Rgb::new(255, 255, 255)));
        assert_eq!(Rgb::from_hex("000000"), Ok(Rgb::new(0, 0, 0)));
        assert_eq!(Rgb::from_hex("#1c1c22"), Ok(Rgb::new(28, 28, 34)));
        assert_eq!(Rgb::from_hex("#1C1C22"), Ok(Rgb::new(28, 28, 34)));

        assert_eq!(Rgb::from_hex("#fff"), Err(ParseRgbError::InvalidLength(4)));
        assert_eq!(
            Rgb::from_hex("#gggggg"),
            Err(ParseRgbError::InvalidHex("#gggggg".to_string()))
        );
    }

    #[test]
    fn rgb_display_and_from_str() {
        let color = Rgb::new(0xab, 0xcd, 0xef);
        assert_eq!(color.to_string(), "#abcdef");
        assert_eq!(Rgb::from_str("#abcdef"), Ok(color));
    }

    #[test]
    fn rgb_serde_toml_roundtrip() {
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Wrapper {
            color: Rgb,
        }
        let original = Wrapper {
            color: Rgb::new(10, 20, 30),
        };
        let toml_str = toml::to_string(&original).unwrap();
        let decoded: Wrapper = toml::from_str(&toml_str).unwrap();
        assert_eq!(decoded, original);
    }

    #[test]
    fn theme_from_toml_with_colors_table() {
        let toml_content = r##"
name = "test-theme"

[colors]
foreground = "#ffffff"
background = "#111111"
cursor = "#ff0000"
selection_bg = "#333333"

[colors.ansi]
black = "#000000"
red = "#ff0000"
green = "#00ff00"
yellow = "#ffff00"
blue = "#0000ff"
magenta = "#ff00ff"
cyan = "#00ffff"
white = "#ffffff"
bright_black = "#888888"
bright_red = "#ff8888"
bright_green = "#88ff88"
bright_yellow = "#ffff88"
bright_blue = "#8888ff"
bright_magenta = "#ff88ff"
bright_cyan = "#88ffff"
bright_white = "#ffffff"
"##;
        let theme = Theme::from_toml(toml_content).unwrap();
        assert_eq!(theme.name, "test-theme");
        assert_eq!(theme.foreground, Rgb::new(255, 255, 255));
        assert_eq!(theme.background, Rgb::new(17, 17, 17));
        assert_eq!(theme.cursor, Rgb::new(255, 0, 0));
        assert_eq!(theme.selection_bg, Rgb::new(51, 51, 51));
        assert_eq!(theme.ansi[1], Rgb::new(255, 0, 0));
        assert_eq!(theme.ansi[2], Rgb::new(0, 255, 0));

        let palette = theme.to_f32_palette();
        let color_1 = palette[1];
        assert!((color_1[0] - 1.0).abs() < 1e-4);
        assert!(color_1[1].abs() < 1e-4);
        assert!(color_1[2].abs() < 1e-4);
        assert!((color_1[3] - 1.0).abs() < 1e-4);
    }

    #[test]
    fn theme_from_toml_with_array_ansi() {
        let toml_content = r##"
name = "array-theme"
foreground = "#aaaaaa"
background = "#222222"
cursor = "#ffffff"
selection_bg = "#444444"
ansi = [
    "#000000", "#111111", "#222222", "#333333",
    "#444444", "#555555", "#666666", "#777777",
    "#888888", "#999999", "#aaaaaa", "#bbbbbb",
    "#cccccc", "#dddddd", "#eeeeee", "#ffffff"
]
"##;
        let theme = Theme::from_toml(toml_content).unwrap();
        assert_eq!(theme.name, "array-theme");
        assert_eq!(theme.ansi[0], Rgb::new(0, 0, 0));
        assert_eq!(theme.ansi[15], Rgb::new(255, 255, 255));
    }

    #[test]
    fn default_dark_ansi_palette_usable() {
        let theme = Theme::default_dark();
        assert_eq!(theme.ansi.len(), 16);
        for (i, color) in theme.ansi.iter().enumerate() {
            assert_ne!(
                *color, theme.background,
                "ANSI color {i} must not match background"
            );
        }
        assert_ne!(theme.foreground, theme.background);
    }

    #[test]
    fn dracula_preset_valid_and_distinct() {
        let theme = Theme::dracula();
        assert_eq!(theme.name, "dracula");
        assert_eq!(theme.ansi.len(), 16);
        for (i, color) in theme.ansi.iter().enumerate() {
            assert_ne!(
                *color, theme.background,
                "ANSI color {i} must not match background"
            );
        }
        assert_ne!(theme.foreground, theme.background);
    }

    #[test]
    fn dracula_toml_matches_dracula_preset() {
        let toml_str = include_str!("../../../themes/dracula.toml");
        let parsed = Theme::from_toml(toml_str).expect("dracula.toml should parse");
        let expected = Theme::dracula();
        assert_eq!(parsed.name, expected.name);
        assert_eq!(parsed.foreground, expected.foreground);
        assert_eq!(parsed.background, expected.background);
        assert_eq!(parsed.cursor, expected.cursor);
        assert_eq!(parsed.selection_bg, expected.selection_bg);
        assert_eq!(parsed.ansi, expected.ansi);
    }

    #[test]
    fn solarized_dark_toml_matches_preset() {
        let toml_str = include_str!("../../../themes/solarized-dark.toml");
        let parsed = Theme::from_toml(toml_str).expect("solarized-dark.toml should parse");
        let expected = Theme::solarized_dark();
        assert_eq!(parsed.name, expected.name);
        assert_eq!(parsed.foreground, expected.foreground);
        assert_eq!(parsed.background, expected.background);
        assert_eq!(parsed.ansi, expected.ansi);
        assert_ne!(parsed.foreground, parsed.background);
    }

    #[test]
    fn solarized_light_toml_matches_preset() {
        let toml_str = include_str!("../../../themes/solarized-light.toml");
        let parsed = Theme::from_toml(toml_str).expect("solarized-light.toml should parse");
        let expected = Theme::solarized_light();
        assert_eq!(parsed.name, expected.name);
        assert_eq!(parsed.foreground, expected.foreground);
        assert_eq!(parsed.background, expected.background);
        assert_eq!(parsed.ansi, expected.ansi);
        assert_ne!(parsed.foreground, parsed.background);
    }

    #[test]
    fn gruvbox_dark_toml_matches_preset() {
        let toml_str = include_str!("../../../themes/gruvbox-dark.toml");
        let parsed = Theme::from_toml(toml_str).expect("gruvbox-dark.toml should parse");
        let expected = Theme::gruvbox_dark();
        assert_eq!(parsed.name, expected.name);
        assert_eq!(parsed.foreground, expected.foreground);
        assert_eq!(parsed.background, expected.background);
        assert_eq!(parsed.ansi, expected.ansi);
        assert_ne!(parsed.foreground, parsed.background);
    }

    #[test]
    fn nord_toml_matches_preset() {
        let toml_str = include_str!("../../../themes/nord.toml");
        let parsed = Theme::from_toml(toml_str).expect("nord.toml should parse");
        let expected = Theme::nord();
        assert_eq!(parsed.name, expected.name);
        assert_eq!(parsed.foreground, expected.foreground);
        assert_eq!(parsed.background, expected.background);
        assert_eq!(parsed.ansi, expected.ansi);
        assert_ne!(parsed.foreground, parsed.background);
    }

    #[test]
    fn one_dark_toml_matches_preset() {
        let toml_str = include_str!("../../../themes/one-dark.toml");
        let parsed = Theme::from_toml(toml_str).expect("one-dark.toml should parse");
        let expected = Theme::one_dark();
        assert_eq!(parsed.name, expected.name);
        assert_eq!(parsed.foreground, expected.foreground);
        assert_eq!(parsed.background, expected.background);
        assert_eq!(parsed.ansi, expected.ansi);
        assert_ne!(parsed.foreground, parsed.background);
    }

    #[test]
    fn all_builtin_presets_are_valid_and_resolvable() {
        let presets = Theme::builtin_presets();
        assert_eq!(presets.len(), 13);
        for name in presets {
            let theme = Theme::preset_by_name(name).expect("preset should resolve");
            assert_eq!(theme.name, *name);
            assert_eq!(theme.ansi.len(), 16);
            assert_ne!(theme.foreground, theme.background);
        }
        assert!(Theme::preset_by_name("nonexistent-theme").is_none());
    }

    #[test]
    fn from_hex_rejects_multibyte_utf8_and_non_hex_ascii_without_panicking() {
        assert_eq!(
            Rgb::from_hex("#1a2b3c").unwrap(),
            Rgb::new(0x1a, 0x2b, 0x3c)
        );
        assert!(matches!(
            Rgb::from_hex("🦀ab"),
            Err(ParseRgbError::InvalidLength(_))
        ));
        assert!(matches!(
            Rgb::from_hex("#+1+2+3"),
            Err(ParseRgbError::InvalidHex(_))
        ));
    }
}
