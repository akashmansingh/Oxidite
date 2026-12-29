//! Interface language. English strings are the keys; a string without a translation is
//! shown in English. The language is chosen once, at launch.

use crate::i18n_table::TABLE;
use std::collections::HashMap;
use std::sync::OnceLock;

/// Stored value and the language's own name.
pub const LANGUAGES: [(&str, &str); 4] = [
    ("en", "English"),
    ("es", "Español"),
    ("fr", "Français"),
    ("de", "Deutsch"),
];

static CHOSEN: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();

fn column(code: &str) -> usize {
    LANGUAGES.iter().position(|(c, _)| *c == code).unwrap_or(0)
}

/// Call once, before anything is drawn.
pub fn set(code: &str) {
    let column = column(code);
    if column > 0 {
        CHOSEN.get_or_init(|| TABLE.iter().map(|row| (row[0], row[column])).collect());
    }
}

#[must_use]
pub fn tr(text: &str) -> &str {
    CHOSEN
        .get()
        .and_then(|map| map.get(text))
        .map_or(text, |t| t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_is_complete_and_unique() {
        let mut keys = std::collections::HashSet::new();
        for row in TABLE {
            assert!(keys.insert(row[0]), "twice: {}", row[0]);
            for text in row {
                assert!(!text.is_empty());
                for mark in ["{}", "%s"] {
                    assert_eq!(
                        text.matches(mark).count(),
                        row[0].matches(mark).count(),
                        "{text}"
                    );
                }
            }
        }
    }

    #[test]
    fn unknown_text_stays_as_it_is() {
        assert_eq!(column("xx"), 0);
        assert_eq!(tr("not in the table"), "not in the table");
    }
}
