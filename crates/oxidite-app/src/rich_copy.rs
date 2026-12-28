//! Copying terminal text with its colors, as HTML and RTF beside the plain text.

use clipboard_rs::{Clipboard, ClipboardContent, ClipboardContext};
use std::fmt::Write as _;
use std::sync::mpsc::{SyncSender, sync_channel};

/// The stored values of the "text formats to copy" setting.
pub const PLAIN: &str = "plain";
pub const HTML: &str = "html";
pub const RTF: &str = "rtf";
pub const BOTH: &str = "both";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

/// One line of a selection as runs of equally styled text.
pub type Line = Vec<(String, Style)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copied {
    pub text: String,
    pub html: Option<String>,
    pub rtf: Option<String>,
}

impl Copied {
    #[must_use]
    pub fn plain(text: String) -> Self {
        Self {
            text,
            html: None,
            rtf: None,
        }
    }

    /// Adds the formats `choice` asks for. `base` is the terminal's own fg and bg.
    #[must_use]
    pub fn styled(text: String, lines: &[Line], base: Style, choice: &str) -> Self {
        Self {
            html: (choice == HTML || choice == BOTH).then(|| html(lines, base)),
            rtf: (choice == RTF || choice == BOTH).then(|| rtf(lines, base)),
            text,
        }
    }

    #[must_use]
    pub fn is_rich(&self) -> bool {
        self.html.is_some() || self.rtf.is_some()
    }
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn html(lines: &[Line], base: Style) -> String {
    let mut out = format!(
        "<meta charset=\"utf-8\"><pre style=\"font-family:monospace;color:{};background-color:{}\">",
        hex(base.fg),
        hex(base.bg)
    );
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        for (text, style) in line {
            let mut css = String::new();
            if style.fg != base.fg {
                let _ = write!(css, "color:{};", hex(style.fg));
            }
            if style.bg != base.bg {
                let _ = write!(css, "background-color:{};", hex(style.bg));
            }
            if style.bold {
                css.push_str("font-weight:bold;");
            }
            if style.italic {
                css.push_str("font-style:italic;");
            }
            let mut decoration = Vec::new();
            if style.underline {
                decoration.push("underline");
            }
            if style.strike {
                decoration.push("line-through");
            }
            if !decoration.is_empty() {
                let _ = write!(css, "text-decoration:{};", decoration.join(" "));
            }
            let escaped = text
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            if css.is_empty() {
                out.push_str(&escaped);
            } else {
                let _ = write!(out, "<span style=\"{css}\">{escaped}</span>");
            }
        }
    }
    out.push_str("</pre>");
    out
}

fn rtf(lines: &[Line], base: Style) -> String {
    let mut colors: Vec<[u8; 3]> = vec![base.fg, base.bg];
    // RTF color numbers start at 1; 0 means "automatic".
    let mut number = |color: [u8; 3]| {
        let at = colors.iter().position(|c| *c == color).unwrap_or_else(|| {
            colors.push(color);
            colors.len() - 1
        });
        at + 1
    };
    let mut body = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            body.push_str("\\line\n");
        }
        for (text, style) in line {
            let _ = write!(
                body,
                "{{\\cf{}\\chshdng0\\chcbpat{}",
                number(style.fg),
                number(style.bg)
            );
            for (on, word) in [
                (style.bold, "\\b"),
                (style.italic, "\\i"),
                (style.underline, "\\ul"),
                (style.strike, "\\strike"),
            ] {
                if on {
                    body.push_str(word);
                }
            }
            body.push(' ');
            for c in text.chars() {
                match c {
                    '\\' | '{' | '}' => {
                        body.push('\\');
                        body.push(c);
                    }
                    ' '..='~' => body.push(c),
                    _ => {
                        // UTF-16 units as signed numbers, each with a `?` fallback.
                        let mut units = [0u16; 2];
                        for unit in c.encode_utf16(&mut units) {
                            let _ = write!(body, "\\u{}?", unit.cast_signed());
                        }
                    }
                }
            }
            body.push('}');
        }
    }
    let mut table = String::from(";");
    for [r, g, b] in colors {
        let _ = write!(table, "\\red{r}\\green{g}\\blue{b};");
    }
    format!(
        "{{\\rtf1\\ansi\\deff0{{\\fonttbl{{\\f0\\fmodern Consolas;}}}}{{\\colortbl{table}}}\\f0 {body}}}"
    )
}

/// Owns the system clipboard on its own thread: talking to it can block, and on X11 the
/// owner has to stay alive for as long as others may paste.
pub struct RichClipboard {
    queue: SyncSender<Copied>,
}

impl RichClipboard {
    /// `failed` is called with the plain text when the formats could not be set.
    #[must_use]
    pub fn start(failed: impl Fn(String) + Send + 'static) -> Option<Self> {
        let (queue, next) = sync_channel::<Copied>(2);
        std::thread::Builder::new()
            .name("rich-clipboard".to_string())
            .spawn(move || {
                let mut context = None;
                for copied in next {
                    if context.is_none() {
                        context = ClipboardContext::new().ok();
                    }
                    let mut contents = vec![ClipboardContent::Text(copied.text.clone())];
                    contents.extend(copied.html.map(ClipboardContent::Html));
                    contents.extend(copied.rtf.map(ClipboardContent::Rtf));
                    let done = context.as_ref().is_some_and(|c| c.set(contents).is_ok());
                    if !done {
                        context = None;
                        failed(copied.text);
                    }
                }
            })
            .ok()?;
        Some(Self { queue })
    }

    /// Returns the copy when it could not be queued.
    pub fn put(&self, copied: Copied) -> Result<(), Copied> {
        self.queue.try_send(copied).map_err(|e| match e {
            std::sync::mpsc::TrySendError::Full(c)
            | std::sync::mpsc::TrySendError::Disconnected(c) => c,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: Style = Style {
        fg: [200, 200, 200],
        bg: [0, 0, 0],
        bold: false,
        italic: false,
        underline: false,
        strike: false,
    };

    fn lines() -> Vec<Line> {
        let red = Style {
            fg: [255, 0, 0],
            bold: true,
            ..BASE
        };
        vec![
            vec![("a<b> ".to_string(), BASE), ("{é}\\".to_string(), red)],
            vec![("😀".to_string(), BASE)],
        ]
    }

    #[test]
    fn html_escapes_and_styles_only_what_differs() {
        let out = Copied::styled("x".into(), &lines(), BASE, HTML);
        let page = out.html.expect("html");
        assert!(page.contains("a&lt;b&gt; <span style=\"color:#ff0000;font-weight:bold;\">"));
        assert!(out.rtf.is_none());
    }

    #[test]
    fn rtf_escapes_braces_and_encodes_unicode() {
        let out = Copied::styled("x".into(), &lines(), BASE, RTF);
        let doc = out.rtf.expect("rtf");
        assert!(doc.contains("\\red255\\green0\\blue0;"));
        assert!(doc.contains("\\b \\{\\u233?\\}\\\\}"));
        // A character outside the basic plane takes two signed units.
        assert!(doc.contains("\\u-10179?\\u-8704?"));
        assert!(out.html.is_none());
    }

    #[test]
    fn plain_adds_nothing() {
        assert!(!Copied::styled("x".into(), &lines(), BASE, PLAIN).is_rich());
    }
}
