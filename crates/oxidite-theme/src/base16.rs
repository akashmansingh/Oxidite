//! Base16 (<https://github.com/tinted-theming/home>) conversion to and from terminal themes.
//!
//! The ANSI mapping is the classic `base16-shell` one: `base00` background, `base05`
//! foreground, `base08`..`base0E` for the six hues, bright hues repeating the normal ones.

use crate::{Rgb, Theme};
use std::fmt::Write as _;

/// The sixteen colors `base00`..`base0F`.
pub type Base16 = [Rgb; 16];

/// Why a Base16 YAML document could not be read.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Base16Error {
    /// A `baseXX` key is absent or is not a six-digit hex color.
    #[error("missing or invalid base{0:02X}")]
    Color(u8),
}

/// Builds a terminal theme from a Base16 palette.
#[must_use]
pub fn theme_from_base16(name: &str, b: &Base16) -> Theme {
    const ANSI: [usize; 16] = [0, 8, 11, 10, 13, 14, 12, 5, 3, 8, 11, 10, 13, 14, 12, 7];
    Theme {
        name: name.to_string(),
        foreground: b[5],
        background: b[0],
        cursor: b[5],
        selection_bg: b[2],
        ansi: ANSI.map(|i| b[i]),
    }
}

/// Generates a Base16 palette from any terminal theme. The grays are interpolated between
/// background and foreground; orange and brown (`base09`, `base0F`), which ANSI lacks, are
/// mixed from red and yellow.
#[must_use]
pub fn base16_from_theme(t: &Theme) -> Base16 {
    let gray = |f: f32| mix(t.foreground, t.background, f);
    let a = &t.ansi;
    [
        t.background,
        gray(0.08),
        t.selection_bg,
        a[8],
        gray(0.70),
        t.foreground,
        gray(0.90).max_contrast(a[15], t.background),
        a[15],
        a[1],
        mix(a[1], a[3], 0.5),
        a[3],
        a[2],
        a[6],
        a[4],
        a[5],
        mix(a[1], t.background, 0.6),
    ]
}

impl Rgb {
    /// Whichever of `self` and `other` stands further from `bg`.
    fn max_contrast(self, other: Rgb, bg: Rgb) -> Rgb {
        let distance = |c: Rgb| {
            u16::from(c.r.abs_diff(bg.r))
                + u16::from(c.g.abs_diff(bg.g))
                + u16::from(c.b.abs_diff(bg.b))
        };
        if distance(other) > distance(self) {
            other
        } else {
            self
        }
    }
}

// The weighted average of two bytes with weights in 0..=1 stays within a byte.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn mix(a: Rgb, b: Rgb, weight_a: f32) -> Rgb {
    let m =
        |x: u8, y: u8| (f32::from(x) * weight_a + f32::from(y) * (1.0 - weight_a)).round() as u8;
    Rgb::new(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b))
}

/// Writes a tinted-theming style scheme file.
#[must_use]
pub fn to_base16_yaml(name: &str, b: &Base16) -> String {
    let clean: String = name
        .chars()
        .filter(|c| !c.is_control() && *c != '"' && *c != '\\')
        .collect();
    let mut out = format!("system: \"base16\"\nname: \"{clean}\"\npalette:\n");
    for (i, c) in b.iter().enumerate() {
        // Writing to a `String` cannot fail.
        let _ = writeln!(out, "  base{i:02X}: \"#{:02x}{:02x}{:02x}\"", c.r, c.g, c.b);
    }
    out
}

/// Reads a Base16 scheme file (both the `palette:` form and the older flat form), returning
/// its name (if any) and colors.
pub fn from_base16_yaml(text: &str) -> Result<(Option<String>, Base16), Base16Error> {
    let mut name = None;
    let mut found: [Option<Rgb>; 16] = [None; 16];
    for line in text.lines() {
        let Some((key, value)) = line.trim().split_once(':') else {
            continue;
        };
        let value = value.trim();
        let value = match value.strip_prefix(['"', '\'']) {
            Some(quoted) => quoted.split(['"', '\'']).next().unwrap_or(""),
            None => value.split_whitespace().next().unwrap_or(""),
        };
        if matches!(key, "name" | "scheme") {
            let full = line.trim().split_once(':').map_or("", |(_, v)| v.trim());
            name = Some(full.trim_matches(['"', '\'']).to_string()).filter(|n| !n.is_empty());
        } else if let Some(hex) = key.strip_prefix("base")
            && hex.len() == 2
            && let Ok(index) = u8::from_str_radix(hex, 16)
            && let Some(slot) = found.get_mut(usize::from(index))
        {
            *slot = Rgb::from_hex(value).ok();
        }
    }
    let mut colors = [Rgb::new(0, 0, 0); 16];
    for (i, slot) in found.iter().enumerate() {
        colors[i] = slot.ok_or(Base16Error::Color(u8::try_from(i).unwrap_or(u8::MAX)))?;
    }
    Ok((name, colors))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp() -> Base16 {
        std::array::from_fn(|i| Rgb::new(u8::try_from(i).unwrap() * 16, 1, 2))
    }

    #[test]
    fn maps_base16_onto_ansi_like_base16_shell() {
        let b = ramp();
        let t = theme_from_base16("ramp", &b);
        assert_eq!((t.background, t.foreground), (b[0], b[5]));
        assert_eq!((t.ansi[1], t.ansi[2], t.ansi[4]), (b[8], b[11], b[13]));
        assert_eq!((t.ansi[8], t.ansi[15]), (b[3], b[7]));
    }

    #[test]
    fn yaml_round_trips_and_rejects_missing_colors() {
        let yaml = to_base16_yaml("My \"Scheme\"", &ramp());
        let (name, colors) = from_base16_yaml(&yaml).unwrap();
        assert_eq!(name.as_deref(), Some("My Scheme"));
        assert_eq!(colors, ramp());
        let cut = yaml.replace("base0F", "nope");
        assert_eq!(from_base16_yaml(&cut), Err(Base16Error::Color(15)));
    }

    #[test]
    fn generates_base16_from_a_terminal_theme() {
        let t = Theme::dracula();
        let b = base16_from_theme(&t);
        assert_eq!((b[0], b[5], b[8]), (t.background, t.foreground, t.ansi[1]));
        assert_eq!(theme_from_base16("x", &b).ansi[4], t.ansi[4]);
    }
}
