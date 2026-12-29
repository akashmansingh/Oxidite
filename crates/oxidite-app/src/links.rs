//! Finds URLs, IPv4 addresses and file paths in a line of terminal text.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Url(String),
    /// A path as printed, without any `:line:column` suffix.
    Path(String),
}

/// Returns the link covering character `col` of `line`, if any.
#[must_use]
pub fn link_at(line: &str, col: usize) -> Option<Link> {
    let chars: Vec<char> = line.chars().collect();
    let is_break =
        |c: &char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '|' | '`' | '\0');
    if chars.get(col).is_none_or(is_break) {
        return None;
    }
    let start = chars[..col].iter().rposition(is_break).map_or(0, |i| i + 1);
    let end = chars[col..]
        .iter()
        .position(is_break)
        .map_or(chars.len(), |i| col + i);
    let token: String = chars[start..end].iter().collect();
    classify(trim_punctuation(&token))
}

fn trim_punctuation(token: &str) -> &str {
    let mut t = token.trim_start_matches(['(', '[', '{']);
    loop {
        let trimmed = t.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        // A closing bracket stays when the token itself opened it, as in wiki URLs.
        let trimmed = match trimmed.chars().last() {
            Some(close @ (')' | ']' | '}')) => {
                let open = match close {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                if trimmed.matches(close).count() > trimmed.matches(open).count() {
                    &trimmed[..trimmed.len() - 1]
                } else {
                    trimmed
                }
            }
            _ => trimmed,
        };
        if trimmed == t {
            return t;
        }
        t = trimmed;
    }
}

fn classify(t: &str) -> Option<Link> {
    if let Some(at) = t.find("http://").or_else(|| t.find("https://")) {
        let url = &t[at..];
        let has_host = url
            .split_once("://")
            .is_some_and(|(_, rest)| !rest.is_empty());
        return has_host.then(|| Link::Url(url.to_string()));
    }
    if is_ipv4_authority(t) {
        return Some(Link::Url(format!("http://{t}")));
    }
    let path = strip_position(t);
    looks_like_path(path).then(|| Link::Path(path.to_string()))
}

/// `a.b.c.d`, optionally with `:port` and a `/path`.
fn is_ipv4_authority(t: &str) -> bool {
    let authority = t.split('/').next().unwrap_or(t);
    let (host, port) = authority
        .split_once(':')
        .map_or((authority, None), |(h, p)| (h, Some(p)));
    let octets: Vec<&str> = host.split('.').collect();
    octets.len() == 4
        && octets.iter().all(|o| o.parse::<u8>().is_ok())
        && port.is_none_or(|p| p.parse::<u16>().is_ok())
}

fn strip_position(mut t: &str) -> &str {
    while let Some((head, tail)) = t.rsplit_once(':') {
        if tail.is_empty() || !tail.bytes().all(|b| b.is_ascii_digit()) {
            break;
        }
        t = head;
    }
    t
}

fn looks_like_path(t: &str) -> bool {
    // UNC paths are left alone: merely touching one can send Windows credentials to that host.
    if t.starts_with(r"\\") || t.starts_with("//") || t.contains("://") {
        return false;
    }
    let drive = t.len() > 2
        && t.as_bytes()[0].is_ascii_alphabetic()
        && t.as_bytes()[1] == b':'
        && matches!(t.as_bytes()[2], b'\\' | b'/');
    let rooted = ["/", "./", "../", "~/", r".\", r"..\", r"~\"]
        .iter()
        .any(|p| t.len() > p.len() && t.starts_with(p));
    let relative_file = t.contains(['/', '\\'])
        && t.rsplit(['/', '\\'])
            .next()
            .is_some_and(|name| name.contains('.') && !name.ends_with('.'));
    drive || rooted || relative_file
}

/// Makes a printed path absolute against the pane's directory and the user's home.
#[must_use]
pub fn resolve_path(raw: &str, cwd: Option<&std::path::Path>) -> Option<PathBuf> {
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix(r"~\")) {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
        return Some(PathBuf::from(home).join(rest));
    }
    if cfg!(windows) && raw.starts_with('/') {
        return Some(PathBuf::from(raw));
    }
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        Some(path)
    } else {
        cwd.map(|dir| dir.join(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(line: &str, needle: &str) -> Option<Link> {
        let col = line[..line.find(needle).unwrap()].chars().count();
        link_at(line, col)
    }

    #[test]
    fn finds_urls_and_addresses() {
        let url = |u: &str| Some(Link::Url(u.to_string()));
        assert_eq!(
            at("see (https://example.com/a_(b)).", "example"),
            url("https://example.com/a_(b)")
        );
        assert_eq!(
            at("listening on 127.0.0.1:3030,", "127"),
            url("http://127.0.0.1:3030")
        );
        assert_eq!(at("version 1.2.3 and 999.1.1.1", "999"), None);
    }

    #[test]
    fn finds_paths_without_their_line_numbers() {
        let path = |p: &str| Some(Link::Path(p.to_string()));
        assert_eq!(at("--> src/app.rs:42:7", "app"), path("src/app.rs"));
        assert_eq!(
            at(r"open C:\Work\a.txt now", "Work"),
            path(r"C:\Work\a.txt")
        );
        assert_eq!(at("cd ~/projects", "proj"), path("~/projects"));
        assert_eq!(at("and/or nothing", "and"), None);
        assert_eq!(at(r"\\evil\share\x.txt", "evil"), None);
    }
}
