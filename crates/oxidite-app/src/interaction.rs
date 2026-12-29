//! Rules behind the interaction and warning settings, kept free of UI so they can be tested.

pub const LARGE_PASTE: usize = 5 * 1024;
const MAX_QUERY: usize = 2000;

/// Why a paste should be confirmed first, if it should. `newline_rule` is `bracketed`
/// (warn only when the shell has no bracketed paste), `always` or `never`.
#[must_use]
pub fn paste_warning(
    text: &str,
    bracketed: bool,
    warn_large: bool,
    newline_rule: &str,
) -> Option<String> {
    let mut reasons = Vec::new();
    if warn_large && text.len() > LARGE_PASTE {
        reasons.push(format!("it is {} KiB", text.len().div_ceil(1024)));
    }
    let lines = text.replace("\r\n", "\n").replace('\r', "\n");
    let has_newline = lines.contains('\n');
    let newline_matters = match newline_rule {
        "always" => true,
        "never" => false,
        _ => !bracketed,
    };
    if has_newline && newline_matters {
        let count = lines.lines().count();
        reasons.push(if count > 1 {
            format!("it has {count} lines")
        } else {
            "it ends with a line break".to_string()
        });
    }
    (!reasons.is_empty()).then(|| reasons.join(" and "))
}

/// The "search web" address for `query`, or `None` if the template is not a web address.
#[must_use]
pub fn search_url(template: &str, query: &str) -> Option<String> {
    let web = template.starts_with("https://") || template.starts_with("http://");
    if !web || !template.contains("%s") || query.trim().is_empty() {
        return None;
    }
    let mut encoded = String::new();
    for byte in query.trim().bytes().take(MAX_QUERY) {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    Some(template.replace("%s", &encoded))
}

/// Points of touchpad movement that count as one wheel notch.
pub const POINTS_PER_NOTCH: f32 = 40.0;

/// Turns wheel movement, in notches, into at most one step. Small touchpad movements are
/// carried over until they add up to a notch.
#[must_use]
pub fn wheel_step(carry: &mut f32, notches: f32) -> i8 {
    *carry += notches;
    if carry.abs() < 1.0 {
        return 0;
    }
    let step = if *carry > 0.0 { 1 } else { -1 };
    *carry = 0.0;
    step
}

/// The next or previous position in a list that wraps around.
#[must_use]
pub fn step(index: usize, len: usize, forward: bool) -> usize {
    if len == 0 {
        return 0;
    }
    (index + if forward { 1 } else { len - 1 }) % len
}

/// Columns `start..=end` of the word at `at`; a delimiter or space selects only itself.
#[must_use]
pub fn word_at(line: &[char], at: usize, delimiters: &str) -> (usize, usize) {
    let part = |c: char| !c.is_whitespace() && c != '\0' && !delimiters.contains(c);
    if !line.get(at).copied().is_some_and(part) {
        return (at, at);
    }
    let start = line[..at]
        .iter()
        .rposition(|&c| !part(c))
        .map_or(0, |i| i + 1);
    let end = line[at..]
        .iter()
        .position(|&c| !part(c))
        .map_or(line.len(), |i| at + i);
    (start, end - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warns_only_when_the_rules_say_so() {
        assert!(paste_warning("ls", false, true, "always").is_none());
        assert!(paste_warning("a\nb", true, true, "bracketed").is_none());
        assert!(paste_warning("a\nb", false, true, "bracketed").is_some());
        assert!(paste_warning("a\nb", true, true, "always").is_some());
        assert!(paste_warning("a\nb", false, true, "never").is_none());
        let big = "x".repeat(LARGE_PASTE + 1);
        assert!(paste_warning(&big, true, true, "never").is_some());
        assert!(paste_warning(&big, true, false, "never").is_none());
    }

    #[test]
    fn search_addresses_encode_the_query() {
        assert_eq!(
            search_url("https://x.test/?q=%s", "a b&c").as_deref(),
            Some("https://x.test/?q=a%20b%26c")
        );
        assert!(search_url("file:///%s", "a").is_none());
        assert!(search_url("https://x.test/", "a").is_none());
    }

    #[test]
    fn a_touchpad_needs_a_whole_notch_per_step() {
        let mut carry = 0.0;
        assert_eq!(wheel_step(&mut carry, 1.0), 1);
        assert_eq!(wheel_step(&mut carry, -0.4), 0);
        assert_eq!(wheel_step(&mut carry, -0.4), 0);
        assert_eq!(wheel_step(&mut carry, -0.4), -1);
    }

    #[test]
    fn switching_wraps_both_ways() {
        assert_eq!(step(2, 3, true), 0);
        assert_eq!(step(0, 3, false), 2);
        assert_eq!(step(0, 0, true), 0);
    }

    #[test]
    fn double_click_stops_at_delimiters() {
        let line: Vec<char> = "cd /usr/bin now".chars().collect();
        assert_eq!(word_at(&line, 5, "/"), (4, 6));
        assert_eq!(word_at(&line, 3, "/"), (3, 3));
        assert_eq!(word_at(&line, 13, "/"), (12, 14));
    }
}
