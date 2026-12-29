//! Community color schemes shipped with Oxidite.
//!
//! `schemes/ansi.txt` holds established schemes from iTerm2-Color-Schemes and
//! `schemes/base16.txt` the tinted-theming Base16 collection, both MIT licensed (see the
//! license files beside them). One scheme per line keeps the data reviewable and small.

use crate::base16::theme_from_base16;
use crate::{Rgb, Theme};
use std::sync::LazyLock;

const ANSI: &str = include_str!("../schemes/ansi.txt");
const BASE16: &str = include_str!("../schemes/base16.txt");

/// Which collection a scheme came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemeSource {
    /// A native 16-color ANSI scheme.
    Ansi,
    /// A Base16 scheme mapped onto ANSI.
    Base16,
}

/// One shipped scheme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogScheme {
    /// Stable identifier stored in preferences: lowercase ASCII, digits and `-`.
    pub id: String,
    /// Display name.
    pub label: String,
    /// Origin collection.
    pub source: SchemeSource,
    /// Terminal colors.
    pub theme: Theme,
}

/// Turns a display name into an identifier. `+` is spelled out so `Dark+` differs from `Dark`.
#[must_use]
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.replace('+', " plus ").chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

fn colors<const N: usize>(text: &str) -> Option<[Rgb; N]> {
    let mut parts = text.split_whitespace();
    let mut out = [Rgb::new(0, 0, 0); N];
    for slot in &mut out {
        *slot = Rgb::from_hex(parts.next()?).ok()?;
    }
    parts.next().is_none().then_some(out)
}

fn rows(data: &'static str) -> impl Iterator<Item = (&'static str, &'static str)> {
    data.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('|'))
}

static CATALOG: LazyLock<Vec<CatalogScheme>> = LazyLock::new(|| {
    let ansi = rows(ANSI).filter_map(|(label, hex)| {
        let c: [Rgb; 20] = colors(hex)?;
        let id = slug(label);
        let theme = Theme {
            name: id.clone(),
            foreground: c[0],
            background: c[1],
            cursor: c[2],
            selection_bg: c[3],
            ansi: std::array::from_fn(|i| c[4 + i]),
        };
        Some(CatalogScheme {
            id,
            label: label.to_string(),
            source: SchemeSource::Ansi,
            theme,
        })
    });
    let base16 = rows(BASE16).filter_map(|(label, hex)| {
        let id = format!("base16-{}", slug(label));
        Some(CatalogScheme {
            theme: theme_from_base16(&id, &colors(hex)?),
            id,
            label: label.to_string(),
            source: SchemeSource::Base16,
        })
    });
    let mut seen = std::collections::HashSet::new();
    ansi.chain(base16)
        .filter(|s| seen.insert(s.id.clone()))
        .collect()
});

/// Every shipped scheme.
#[must_use]
pub fn catalog() -> &'static [CatalogScheme] {
    &CATALOG
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ships_every_line_of_both_collections() {
        let lines = rows(ANSI).count() + rows(BASE16).count();
        assert!(lines >= 150);
        assert_eq!(catalog().len(), lines, "a line was malformed or duplicated");
    }

    #[test]
    fn ids_are_safe_and_well_known_schemes_resolve() {
        for s in catalog() {
            assert!(!s.id.is_empty() && s.id.len() <= 64, "{}", s.id);
            assert!(
                s.id.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            );
        }
        for id in ["dracula", "base16-nord", "base16-gruvbox-dark-hard"] {
            assert!(catalog().iter().any(|s| s.id == id), "{id}");
        }
        assert_eq!(slug("Dark+ (Modern)"), "dark-plus-modern");
    }
}
