//! Native GFM Markdown renderer. Supports headings, fenced code blocks with Copy button, pipe tables with
//! alignment, blockquotes, unordered/ordered/task lists, horizontal rules, inline code, bold, and
//! safe http(s) links.

use crate::theme_sync;
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontFamily, FontId, Frame, Layout, Margin, RichText,
    Stroke, TextureHandle, Vec2,
    text::{LayoutJob, TextFormat},
};
use std::collections::{HashMap, VecDeque};

const MAX_CACHED_IMAGES: usize = 64;

pub enum MdImageEntry {
    Loading,
    Ready {
        texture: TextureHandle,
        size: [usize; 2],
    },
    Failed(String),
}

#[derive(Default)]
pub struct MdImageCache {
    pub entries: HashMap<String, MdImageEntry>,
    order: VecDeque<String>,
}

impl MdImageCache {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    pub fn insert_loading(&mut self, key: String) {
        self.touch_key(&key);
        self.entries.insert(key, MdImageEntry::Loading);
        self.evict_excess();
    }

    pub fn insert_result(
        &mut self,
        ctx: &egui::Context,
        key: String,
        res: Result<Vec<u8>, String>,
    ) {
        self.touch_key(&key);
        match res {
            Ok(bytes) => match decode_image_bytes(&bytes) {
                Ok((color_img, size)) => {
                    let texture = ctx.load_texture(
                        format!("md_img:{key}"),
                        color_img,
                        egui::TextureOptions::LINEAR,
                    );
                    self.entries
                        .insert(key, MdImageEntry::Ready { texture, size });
                }
                Err(e) => {
                    self.entries.insert(key, MdImageEntry::Failed(e));
                }
            },
            Err(e) => {
                self.entries.insert(key, MdImageEntry::Failed(e));
            }
        }
        self.evict_excess();
    }

    fn touch_key(&mut self, key: &str) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_string());
    }

    fn evict_excess(&mut self) {
        while self.order.len() > MAX_CACHED_IMAGES {
            if let Some(old) = self.order.pop_front() {
                self.entries.remove(&old);
            }
        }
    }

    pub fn can_accept_new_request(&self) -> bool {
        let loading_count = self
            .entries
            .values()
            .filter(|e| matches!(e, MdImageEntry::Loading))
            .count();
        loading_count < MAX_CACHED_IMAGES
    }
}

fn decode_image_bytes(bytes: &[u8]) -> Result<(egui::ColorImage, [usize; 2]), String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let dyn_img = reader.decode().map_err(|e| e.to_string())?;
    let rgba = dyn_img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let color_img = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    Ok((color_img, size))
}

/// Safely reads an allowlisted local image file as a loopback fallback (max 10 MiB, strictly
/// confined within one of `allowed_roots` after canonicalization).
#[must_use]
pub fn read_local_image_fallback(path: &str, allowed_roots: &[&str]) -> Option<Vec<u8>> {
    use std::io::Read as _;
    const MAX_LOCAL_IMAGE_BYTES: usize = 10 * 1024 * 1024;
    if !is_supported_image_ext(path) {
        return None;
    }
    let canon_target = std::fs::canonicalize(path).ok()?;
    if !canon_target.is_file() {
        return None;
    }
    let within_root = allowed_roots.iter().any(|root| {
        let trimmed = root.trim();
        if trimmed.is_empty() {
            return false;
        }
        let Ok(canon_root) = std::fs::canonicalize(trimmed) else {
            return false;
        };
        canon_root.parent().is_some() && canon_target.starts_with(&canon_root)
    });
    if !within_root {
        return None;
    }
    let file = std::fs::File::open(&canon_target).ok()?;
    let mut buf = Vec::new();
    file.take((MAX_LOCAL_IMAGE_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_LOCAL_IMAGE_BYTES {
        return None;
    }
    Some(buf)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MdBlock {
    Heading {
        level: u8,
        text: String,
    },
    Code(String),
    Image {
        alt: String,
        src: String,
    },
    Table {
        headers: Vec<String>,
        aligns: Vec<Option<TableAlign>>,
        rows: Vec<Vec<String>>,
    },
    Blockquote(String),
    UnorderedList(Vec<ListItem>),
    OrderedList(Vec<String>),
    Hr,
    Paragraph(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ListItem {
    Plain(String),
    Task { checked: bool, text: String },
}

/// Splits one table row on unescaped `|` outside inline code spans; trims outer pipes and cells.
#[must_use]
pub fn split_table_row(row: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut in_code = false;
    let text = row.trim();
    let chars: Vec<char> = text.chars().collect();
    let mut k = 0usize;
    while k < chars.len() {
        let ch = chars[k];
        if ch == '\\' && chars.get(k + 1) == Some(&'|') {
            cur.push('|');
            k += 2;
            continue;
        }
        if ch == '`' {
            in_code = !in_code;
            cur.push(ch);
        } else if ch == '|' && !in_code {
            cells.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
        k += 1;
    }
    cells.push(cur.trim().to_string());
    if text.starts_with('|') && !cells.is_empty() {
        cells.remove(0);
    }
    if text.ends_with('|') && !text.ends_with("\\|") && !cells.is_empty() {
        cells.pop();
    }
    cells
}

fn parse_delimiter_row(row: &str) -> Option<Vec<Option<TableAlign>>> {
    let trimmed = row.trim();
    if !trimmed.contains('-') {
        return None;
    }
    if !trimmed.contains('|') && !(trimmed.starts_with(':') || trimmed.starts_with('-')) {
        return None;
    }
    let cells = split_table_row(row);
    if cells.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(cells.len());
    for cell in cells {
        let inner = cell.trim_matches(':');
        if inner.is_empty() || !inner.bytes().all(|b| b == b'-') {
            return None;
        }
        let l = cell.starts_with(':');
        let r = cell.ends_with(':');
        aligns.push(match (l, r) {
            (true, true) => Some(TableAlign::Center),
            (false, true) => Some(TableAlign::Right),
            (true, false) => Some(TableAlign::Left),
            (false, false) => None,
        });
    }
    Some(aligns)
}

fn is_table_start(lines: &[&str], i: usize) -> bool {
    let head = lines.get(i).copied().unwrap_or("");
    if !head.contains('|') {
        return false;
    }
    let next = lines.get(i + 1).copied().unwrap_or("");
    let Some(aligns) = parse_delimiter_row(next) else {
        return false;
    };
    aligns.len() == split_table_row(head).len()
}

fn is_hr_line(line: &str) -> bool {
    let t = line.trim();
    if t.len() < 3 {
        return false;
    }
    let first = t.as_bytes()[0];
    matches!(first, b'-' | b'_' | b'*') && t.bytes().all(|b| b == first || b == b' ')
}

fn heading_parts(line: &str) -> Option<(u8, &str)> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = line[hashes..].strip_prefix(' ')?;
    let title = rest.trim();
    if title.is_empty() {
        None
    } else {
        Some((hashes.min(4) as u8, title))
    }
}

fn unordered_item(line: &str) -> Option<&str> {
    let t = line.trim_start();
    t.strip_prefix("- ")
        .or_else(|| t.strip_prefix("* "))
        .or_else(|| t.strip_prefix("+ "))
}

fn ordered_item(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let digits = t.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    t[digits..].strip_prefix(". ")
}

fn blockquote_text(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let rest = t.strip_prefix('>')?;
    Some(rest.strip_prefix(' ').unwrap_or(rest))
}

fn is_block_boundary(lines: &[&str], i: usize) -> bool {
    let line = lines.get(i).copied().unwrap_or("");
    let t = line.trim_start();
    t.is_empty()
        || t.starts_with("```")
        || is_table_start(lines, i)
        || heading_parts(line).is_some()
        || unordered_item(line).is_some()
        || ordered_item(line).is_some()
        || blockquote_text(line).is_some()
        || is_hr_line(line)
        || parse_markdown_image_line(line).is_some()
        || contains_html_block_or_img(line)
}

#[must_use]
pub fn is_supported_image_ext(path: &str) -> bool {
    let clean = path.split(['?', '#']).next().unwrap_or(path).trim();
    clean.rsplit('.').next().is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif"
        )
    })
}

/// Resolves an image `src` path relative to `base_md_path`, rejecting URL schemes and keeping traversal normalized.
#[must_use]
pub fn resolve_local_image_path(base_md_path: &str, img_src: &str) -> Option<String> {
    let mut clean = img_src
        .trim()
        .trim_matches(|c| c == '"' || c == '\'' || c == '<' || c == '>');
    if let Some((before_frag, _)) = clean.split_once('#') {
        clean = before_frag;
    }
    if let Some((before_q, _)) = clean.split_once('?') {
        clean = before_q;
    }
    clean = clean.trim();
    if clean.is_empty() {
        return None;
    }
    let lc = clean.to_ascii_lowercase();
    if lc.starts_with("http://")
        || lc.starts_with("https://")
        || lc.starts_with("data:")
        || lc.starts_with("javascript:")
        || lc.starts_with("vbscript:")
        || lc.starts_with("file:")
    {
        return None;
    }
    if !is_supported_image_ext(clean) {
        return None;
    }

    let base_norm = base_md_path.replace('\\', "/");
    let src_norm = clean.replace('\\', "/");

    let combined = if src_norm.starts_with('/')
        || (src_norm.len() >= 3
            && src_norm.as_bytes()[0].is_ascii_alphabetic()
            && src_norm.as_bytes()[1] == b':'
            && src_norm.as_bytes()[2] == b'/')
    {
        src_norm
    } else if let Some((dir, _)) = base_norm.rsplit_once('/') {
        if dir.is_empty() {
            src_norm
        } else {
            format!("{dir}/{src_norm}")
        }
    } else {
        src_norm
    };

    // Normalize `.` and `..` segments cleanly while preserving Windows drive prefix or leading `/`
    let mut drive_prefix: Option<String> = None;
    let mut abs_root = false;
    let mut rest = combined.as_str();
    if rest.len() >= 2 && rest.as_bytes()[0].is_ascii_alphabetic() && rest.as_bytes()[1] == b':' {
        drive_prefix = Some(rest[..2].to_string());
        rest = rest[2..].trim_start_matches('/');
        abs_root = true;
    } else if rest.starts_with('/') {
        abs_root = true;
        rest = rest.trim_start_matches('/');
    }

    let mut stack: Vec<&str> = Vec::new();
    for seg in rest.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if !stack.is_empty() && *stack.last().unwrap_or(&"") != ".." {
                stack.pop();
            } else if !abs_root {
                stack.push("..");
            }
        } else {
            stack.push(seg);
        }
    }

    if stack.is_empty() {
        return None;
    }
    let joined = stack.join("/");
    Some(match drive_prefix {
        Some(drv) => format!("{drv}/{joined}"),
        None if abs_root => format!("/{joined}"),
        None => joined,
    })
}

fn parse_markdown_image_line(line: &str) -> Option<(String, String)> {
    let t = line.trim();
    let rest = t.strip_prefix("![")?;
    let rb = rest.find("](")?;
    let alt = rest[..rb].trim().to_string();
    let after = &rest[rb + 2..];
    let rp = after.rfind(')')?;
    if !after[rp + 1..].trim().is_empty() {
        return None;
    }
    let mut url_part = after[..rp].trim();
    // Handle optional title: `path/to/img.png "title"`
    if let Some((first, _)) = url_part.split_once(char::is_whitespace)
        && !url_part.starts_with('<')
    {
        url_part = first.trim();
    }
    let src = url_part.trim_matches(['<', '>', '"', '\'']).trim();
    if src.is_empty() {
        return None;
    }
    Some((alt, src.to_string()))
}

fn extract_html_attr(tag: &str, attr: &str) -> Option<String> {
    let lc = tag.to_ascii_lowercase();
    for quote in ['"', '\''] {
        let needle = format!("{attr}={quote}");
        if let Some(pos) = lc.find(&needle) {
            let start = pos + needle.len();
            if let Some(end_rel) = tag[start..].find(quote) {
                return Some(tag[start..start + end_rel].trim().to_string());
            }
        }
    }
    None
}

fn extract_html_images(line: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let lc = line.to_ascii_lowercase();
    let mut idx = 0usize;
    while let Some(rel) = lc[idx..].find("<img") {
        let start = idx + rel;
        let Some(end_rel) = lc[start..].find('>') else {
            break;
        };
        let tag = &line[start..=start + end_rel];
        if let Some(src) = extract_html_attr(tag, "src")
            && !src.is_empty()
        {
            let alt = extract_html_attr(tag, "alt").unwrap_or_default();
            out.push((alt, src));
        }
        idx = start + end_rel + 1;
    }
    out
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .trim()
        .to_string()
}

fn contains_html_block_or_img(line: &str) -> bool {
    let t = line.trim().to_ascii_lowercase();
    t.contains("<img")
        || matches!(
            t.as_str(),
            "<details>"
                | "</details>"
                | "<table>"
                | "</table>"
                | "<thead>"
                | "</thead>"
                | "<tbody>"
                | "</tbody>"
                | "<tr>"
                | "</tr>"
                | "<td>"
                | "</td>"
                | "</p>"
                | "</div>"
        )
        || t.starts_with("<summary")
        || t.starts_with("<p ")
        || t == "<p>"
        || t.starts_with("<td ")
        || t.starts_with("<div ")
}

fn parse_blocks(src: &str) -> Vec<MdBlock> {
    let normalized = src.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut blocks = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];

        if line.trim_start().starts_with("```") {
            let mut code_lines = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with("```") {
                code_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            blocks.push(MdBlock::Code(code_lines.join("\n")));
            continue;
        }

        if is_table_start(&lines, i) {
            let headers = split_table_row(line);
            let aligns = parse_delimiter_row(lines[i + 1]).unwrap_or_default();
            i += 2;
            let mut rows = Vec::new();
            while i < lines.len() && !lines[i].trim().is_empty() && lines[i].contains('|') {
                let mut row_cells = split_table_row(lines[i]);
                row_cells.resize(headers.len(), String::new());
                rows.push(row_cells);
                i += 1;
            }
            blocks.push(MdBlock::Table {
                headers,
                aligns,
                rows,
            });
            continue;
        }

        if let Some((alt, src)) = parse_markdown_image_line(line) {
            blocks.push(MdBlock::Image { alt, src });
            i += 1;
            continue;
        }

        if contains_html_block_or_img(line) {
            for (alt, src) in extract_html_images(line) {
                blocks.push(MdBlock::Image { alt, src });
            }
            let lc = line.trim().to_ascii_lowercase();
            if lc.contains("<summary") {
                let text = strip_html_tags(line);
                if !text.is_empty() {
                    blocks.push(MdBlock::Paragraph(format!("**{text}**")));
                }
            } else if !lc.contains("<img") {
                let text = strip_html_tags(line);
                if !text.is_empty() {
                    blocks.push(MdBlock::Paragraph(text));
                }
            }
            i += 1;
            continue;
        }

        if line.trim().is_empty() {
            i += 1;
            continue;
        }

        if is_hr_line(line) {
            blocks.push(MdBlock::Hr);
            i += 1;
            continue;
        }

        if let Some((level, title)) = heading_parts(line) {
            blocks.push(MdBlock::Heading {
                level,
                text: title.to_string(),
            });
            i += 1;
            continue;
        }

        if blockquote_text(line).is_some() {
            let mut q = Vec::new();
            while i < lines.len()
                && let Some(part) = blockquote_text(lines[i])
            {
                q.push(part.trim());
                i += 1;
            }
            blocks.push(MdBlock::Blockquote(q.join(" ")));
            continue;
        }

        if unordered_item(line).is_some() {
            let mut items = Vec::new();
            while i < lines.len()
                && let Some(raw) = unordered_item(lines[i])
            {
                if let Some(after) = raw.strip_prefix("[ ] ") {
                    items.push(ListItem::Task {
                        checked: false,
                        text: after.to_string(),
                    });
                } else if let Some(after) = raw
                    .strip_prefix("[x] ")
                    .or_else(|| raw.strip_prefix("[X] "))
                {
                    items.push(ListItem::Task {
                        checked: true,
                        text: after.to_string(),
                    });
                } else {
                    items.push(ListItem::Plain(raw.to_string()));
                }
                i += 1;
            }
            blocks.push(MdBlock::UnorderedList(items));
            continue;
        }

        if ordered_item(line).is_some() {
            let mut items = Vec::new();
            while i < lines.len()
                && let Some(raw) = ordered_item(lines[i])
            {
                items.push(raw.to_string());
                i += 1;
            }
            blocks.push(MdBlock::OrderedList(items));
            continue;
        }

        let mut p_lines = Vec::new();
        while i < lines.len() && !is_block_boundary(&lines, i) {
            p_lines.push(lines[i].trim());
            i += 1;
        }
        if !p_lines.is_empty() {
            blocks.push(MdBlock::Paragraph(p_lines.join(" ")));
        }
    }

    blocks
}

#[derive(Debug, Clone)]
enum InlineSeg {
    Plain(String),
    Code(String),
    Bold(String),
    Link { label: String, url: String },
}

fn parse_inline(text: &str) -> Vec<InlineSeg> {
    let mut segs = Vec::new();
    let mut plain = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;

    let flush_plain = |segs: &mut Vec<InlineSeg>, plain: &mut String| {
        if !plain.is_empty() {
            segs.push(InlineSeg::Plain(std::mem::take(plain)));
        }
    };

    while i < chars.len() {
        if chars[i] == '`'
            && let Some(end) = chars[i + 1..].iter().position(|&c| c == '`')
            && end > 0
        {
            flush_plain(&mut segs, &mut plain);
            let code: String = chars[i + 1..i + 1 + end].iter().collect();
            segs.push(InlineSeg::Code(code));
            i = i + 2 + end;
            continue;
        }

        if chars[i] == '*'
            && chars.get(i + 1) == Some(&'*')
            && let Some(rel) = (i + 2..chars.len().saturating_sub(1))
                .find(|&k| chars[k] == '*' && chars[k + 1] == '*')
            && rel > i + 2
        {
            flush_plain(&mut segs, &mut plain);
            let bold: String = chars[i + 2..rel].iter().collect();
            segs.push(InlineSeg::Bold(bold));
            i = rel + 2;
            continue;
        }

        if chars[i] == '<'
            && let Some(gt) = chars[i + 1..].iter().position(|&c| c == '>')
        {
            let tag_inner: String = chars[i + 1..i + 1 + gt].iter().collect();
            let tag_lc = tag_inner.trim().to_ascii_lowercase();
            if tag_lc == "br" || tag_lc == "br/" || tag_lc == "br /" {
                flush_plain(&mut segs, &mut plain);
                plain.push(' ');
                i = i + 2 + gt;
                continue;
            }
            let mut handled_wrapper = false;
            for (open_t, close_t, is_bold) in [
                ("strong", "</strong>", true),
                ("b", "</b>", true),
                ("code", "</code>", false),
                ("kbd", "</kbd>", false),
            ] {
                if tag_lc == open_t || tag_lc.starts_with(&format!("{open_t} ")) {
                    let rest_str: String = chars[i + 2 + gt..].iter().collect();
                    if let Some(end_b) = rest_str.to_ascii_lowercase().find(close_t) {
                        flush_plain(&mut segs, &mut plain);
                        let inner = strip_html_tags(&rest_str[..end_b]);
                        if !inner.is_empty() {
                            if is_bold {
                                segs.push(InlineSeg::Bold(inner));
                            } else {
                                segs.push(InlineSeg::Code(inner));
                            }
                        }
                        let consumed_chars = rest_str[..end_b].chars().count() + close_t.len();
                        i = i + 2 + gt + consumed_chars;
                        handled_wrapper = true;
                        break;
                    }
                }
            }
            if handled_wrapper {
                continue;
            }
            if !tag_lc.starts_with("http") {
                i = i + 2 + gt;
                continue;
            }
        }

        // Linked badge image `[![alt](img)](url)` or inline `![alt](src)`
        if chars[i] == '[' && chars.get(i + 1) == Some(&'!') && chars.get(i + 2) == Some(&'[') {
            let rest: String = chars[i + 3..].iter().collect();
            if let Some(rb1) = rest.find("](")
                && let Some(rp1) = rest[rb1 + 2..].find(")](")
                && let Some(rp2) = rest[rb1 + 2 + rp1 + 3..].find(')')
            {
                let alt = rest[..rb1].to_string();
                let url = rest[rb1 + 2 + rp1 + 3..rb1 + 2 + rp1 + 3 + rp2]
                    .trim()
                    .to_string();
                flush_plain(&mut segs, &mut plain);
                if url.starts_with("http://") || url.starts_with("https://") {
                    segs.push(InlineSeg::Link {
                        label: if alt.is_empty() { url.clone() } else { alt },
                        url,
                    });
                } else {
                    segs.push(InlineSeg::Plain(alt));
                }
                i += 3 + rest[..rb1 + 2 + rp1 + 3 + rp2 + 1].chars().count();
                continue;
            }
        }

        if chars[i] == '!'
            && chars.get(i + 1) == Some(&'[')
            && let Some(cb) = chars[i + 2..].iter().position(|&c| c == ']')
        {
            let close_br = i + 2 + cb;
            if chars.get(close_br + 1) == Some(&'(')
                && let Some(cp) = chars[close_br + 2..].iter().position(|&c| c == ')')
            {
                let alt: String = chars[i + 2..close_br].iter().collect();
                flush_plain(&mut segs, &mut plain);
                if !alt.trim().is_empty() {
                    segs.push(InlineSeg::Plain(format!("[{}]", alt.trim())));
                }
                i = close_br + 3 + cp;
                continue;
            }
        }

        if chars[i] == '['
            && let Some(cb) = chars[i + 1..].iter().position(|&c| c == ']')
        {
            let close_br = i + 1 + cb;
            if chars.get(close_br + 1) == Some(&'(')
                && let Some(cp) = chars[close_br + 2..].iter().position(|&c| c == ')')
            {
                let label: String = chars[i + 1..close_br].iter().collect();
                let url: String = chars[close_br + 2..close_br + 2 + cp].iter().collect();
                let url_trim = url.trim().to_string();
                flush_plain(&mut segs, &mut plain);
                if url_trim.starts_with("http://") || url_trim.starts_with("https://") {
                    segs.push(InlineSeg::Link {
                        label,
                        url: url_trim,
                    });
                } else {
                    segs.push(InlineSeg::Plain(label));
                }
                i = close_br + 3 + cp;
                continue;
            }
        }

        plain.push(chars[i]);
        i += 1;
    }

    flush_plain(&mut segs, &mut plain);
    segs
}

fn build_inline_job(
    text: &str,
    base_size: f32,
    bold_base: bool,
    color: Color32,
    p: &UiPalette,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let base_font = if bold_base {
        theme_sync::font_bold(base_size)
    } else {
        FontId::proportional(base_size)
    };
    let bold_font = theme_sync::font_bold(base_size);
    let code_font = FontId::new((base_size - 1.5).max(11.0), FontFamily::Monospace);

    let base_fmt = TextFormat {
        font_id: base_font,
        color,
        ..Default::default()
    };
    let bold_fmt = TextFormat {
        font_id: bold_font,
        color: p.fg32(),
        ..Default::default()
    };
    let code_fmt = TextFormat {
        font_id: code_font,
        color: p.acc2_32(),
        background: p.bg3_32(),
        ..Default::default()
    };
    let link_fmt = TextFormat {
        font_id: FontId::proportional(base_size),
        color: p.acc32(),
        underline: Stroke::new(1.0_f32, p.acc32()),
        ..Default::default()
    };

    for seg in parse_inline(text) {
        match seg {
            InlineSeg::Plain(t) => job.append(&strip_vs16(&t), 0.0, base_fmt.clone()),
            InlineSeg::Bold(t) => job.append(&strip_vs16(&t), 0.0, bold_fmt.clone()),
            InlineSeg::Code(t) => {
                job.append(&format!(" {} ", strip_vs16(&t)), 0.0, code_fmt.clone());
            }
            InlineSeg::Link { label, .. } => {
                job.append(&strip_vs16(&label), 0.0, link_fmt.clone());
            }
        }
    }
    job
}

fn strip_vs16(s: &str) -> String {
    if s.contains('\u{FE0F}') {
        s.replace('\u{FE0F}', "")
    } else {
        s.to_string()
    }
}

fn render_inline_ui(
    ui: &mut egui::Ui,
    text: &str,
    base_size: f32,
    bold_base: bool,
    color: Color32,
    p: &UiPalette,
    open_url: &mut Option<String>,
) {
    let segs = parse_inline(text);
    let has_links = segs.iter().any(|s| matches!(s, InlineSeg::Link { .. }));
    if !has_links {
        let job = build_inline_job(text, base_size, bold_base, color, p);
        ui.add(egui::Label::new(job).wrap());
        return;
    }

    let font_main = if bold_base {
        theme_sync::font_bold(base_size)
    } else {
        FontId::proportional(base_size)
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(2.0, 2.0);
        for seg in segs {
            match seg {
                InlineSeg::Plain(t) => {
                    ui.label(RichText::new(t).font(font_main.clone()).color(color));
                }
                InlineSeg::Bold(t) => {
                    ui.label(
                        RichText::new(t)
                            .font(theme_sync::font_bold(base_size))
                            .color(p.fg32()),
                    );
                }
                InlineSeg::Code(t) => {
                    Frame::new()
                        .fill(p.bg3_32())
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(5, 1))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(t)
                                    .monospace()
                                    .size((base_size - 1.5).max(11.0))
                                    .color(p.acc2_32()),
                            );
                        });
                }
                InlineSeg::Link { label, url } => {
                    let resp = ui.add(
                        egui::Label::new(
                            RichText::new(label)
                                .font(FontId::proportional(base_size))
                                .color(p.acc32())
                                .underline(),
                        )
                        .sense(egui::Sense::click()),
                    );
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.on_hover_text(&url).clicked() {
                        *open_url = Some(url);
                    }
                }
            }
        }
    });
}

/// Renders Markdown with image cache loading inside the file previewer (`#filebody`) and returns any clicked URL.
pub fn show_markdown_with_images<'a>(
    ui: &mut egui::Ui,
    md: &str,
    p: &UiPalette,
    base_md_path: &str,
    mut image_cache: Option<&'a mut MdImageCache>,
    request_image: &mut dyn FnMut(&mut MdImageCache, &str),
) -> Option<String> {
    let blocks = parse_blocks(md);
    let mut open_url: Option<String> = None;

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 8.0;

        for (idx, block) in blocks.into_iter().enumerate() {
            match block {
                MdBlock::Image { alt, src } => {
                    let lower = src.trim().to_ascii_lowercase();
                    if lower.starts_with("http://") || lower.starts_with("https://") {
                        let label = if alt.is_empty() {
                            src.clone()
                        } else {
                            format!("[image: {alt}]")
                        };
                        if ui
                            .link(RichText::new(label).size(12.5).color(p.acc2_32()))
                            .clicked()
                        {
                            open_url = Some(src);
                        }
                        continue;
                    }
                    let Some(resolved) = resolve_local_image_path(base_md_path, &src) else {
                        ui.label(
                            RichText::new(format!(
                                "[image: {}]",
                                if alt.is_empty() { &src } else { &alt }
                            ))
                            .size(12.0)
                            .color(p.mute32()),
                        );
                        continue;
                    };

                    if let Some(cache) = image_cache.as_deref_mut() {
                        let mut suppressed_cap = false;
                        if !cache.entries.contains_key(&resolved) {
                            if cache.entries.len() < MAX_CACHED_IMAGES
                                && cache.can_accept_new_request()
                            {
                                request_image(cache, &resolved);
                            } else {
                                suppressed_cap = true;
                            }
                        }
                        if suppressed_cap && !cache.entries.contains_key(&resolved) {
                            ui.label(
                                RichText::new(format!(
                                    "[image: {}]",
                                    if alt.is_empty() { &src } else { &alt }
                                ))
                                .size(12.0)
                                .color(p.mute32()),
                            );
                            continue;
                        }
                        match cache.entries.get(&resolved) {
                            Some(MdImageEntry::Ready { texture, size }) => {
                                let max_w = ui.available_width().clamp(140.0, 720.0);
                                let max_h = 460.0_f32;
                                let [iw, ih] = *size;
                                let scale = (max_w / iw.max(1) as f32)
                                    .min(max_h / ih.max(1) as f32)
                                    .min(1.0);
                                let draw_size = Vec2::new(
                                    (iw as f32 * scale).round().max(1.0),
                                    (ih as f32 * scale).round().max(1.0),
                                );
                                Frame::new()
                                    .fill(p.bg2_32())
                                    .stroke(Stroke::new(1.0_f32, p.line32()))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::same(6))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Image::new((texture.id(), draw_size))
                                                .corner_radius(CornerRadius::same(5)),
                                        );
                                        if !alt.is_empty() {
                                            ui.add_space(4.0);
                                            ui.label(
                                                RichText::new(&alt).size(11.5).color(p.mute32()),
                                            );
                                        }
                                    });
                            }
                            Some(MdImageEntry::Loading) => {
                                Frame::new()
                                    .fill(p.bg2_32())
                                    .stroke(Stroke::new(1.0_f32, p.line32()))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 10))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(format!("Loading image ({src})..."))
                                                .monospace()
                                                .size(11.5)
                                                .color(p.mute32()),
                                        );
                                    });
                            }
                            Some(MdImageEntry::Failed(err)) => {
                                Frame::new()
                                    .fill(p.bg2_32())
                                    .stroke(Stroke::new(1.0_f32, p.line32()))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 10))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "Image unavailable ({src}): {err}"
                                            ))
                                            .size(11.5)
                                            .color(p.mute32()),
                                        );
                                    });
                            }
                            None => {}
                        }
                    } else {
                        ui.label(
                            RichText::new(format!(
                                "[image: {}]",
                                if alt.is_empty() { &src } else { &alt }
                            ))
                            .size(12.0)
                            .color(p.mute32()),
                        );
                    }
                }
                MdBlock::Heading { level, text } => {
                    let size = match level {
                        1 => 21.0,
                        2 => 17.5,
                        3 => 15.0,
                        _ => 13.8,
                    };
                    if idx > 0 {
                        ui.add_space(match level {
                            1 | 2 => 8.0,
                            _ => 4.0,
                        });
                    }
                    let col = if level == 4 { p.mute32() } else { p.fg32() };
                    render_inline_ui(ui, &text, size, true, col, p, &mut open_url);
                    if level == 1 {
                        let (r, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 4.0),
                            egui::Sense::hover(),
                        );
                        ui.painter().line_segment(
                            [
                                egui::Pos2::new(r.left(), r.center().y),
                                egui::Pos2::new(r.right(), r.center().y),
                            ],
                            Stroke::new(1.0_f32, p.line32()),
                        );
                    }
                }
                MdBlock::Hr => {
                    let (r, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), 10.0),
                        egui::Sense::hover(),
                    );
                    ui.painter().line_segment(
                        [
                            egui::Pos2::new(r.left(), r.center().y),
                            egui::Pos2::new(r.right(), r.center().y),
                        ],
                        Stroke::new(1.0_f32, p.line32()),
                    );
                }
                MdBlock::Code(code) => {
                    Frame::new()
                        .fill(p.bg2_32())
                        .stroke(Stroke::new(1.0_f32, p.line32()))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                                    let copy_btn = egui::Button::new(
                                        RichText::new("Copy").size(11.0).color(p.mute32()),
                                    )
                                    .fill(p.bg3_32())
                                    .stroke(Stroke::new(1.0_f32, p.line32()))
                                    .corner_radius(CornerRadius::same(5));
                                    if ui.add(copy_btn).clicked() {
                                        ui.ctx().copy_text(code.clone());
                                    }
                                    ui.with_layout(Layout::left_to_right(Align::TOP), |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&code)
                                                    .monospace()
                                                    .size(12.2)
                                                    .color(p.fg32()),
                                            )
                                            .wrap(),
                                        );
                                    });
                                });
                            });
                        });
                }
                MdBlock::Blockquote(text) => {
                    let resp = Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(
                            p.bg2.r, p.bg2.g, p.bg2.b, 140,
                        ))
                        .inner_margin(Margin {
                            left: 14,
                            right: 12,
                            top: 8,
                            bottom: 8,
                        })
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            render_inline_ui(ui, &text, 13.5, false, p.mute32(), p, &mut open_url);
                        })
                        .response;
                    ui.painter().rect_filled(
                        egui::Rect::from_min_size(
                            resp.rect.min,
                            Vec2::new(3.0, resp.rect.height()),
                        ),
                        CornerRadius::same(1),
                        p.acc2_32(),
                    );
                }
                MdBlock::UnorderedList(items) => {
                    for item in items {
                        ui.horizontal_top(|ui| {
                            ui.add_space(10.0);
                            match item {
                                ListItem::Plain(t) => {
                                    ui.label(RichText::new("•").size(14.0).color(p.fg32()));
                                    render_inline_ui(
                                        ui,
                                        &t,
                                        13.8,
                                        false,
                                        p.fg32(),
                                        p,
                                        &mut open_url,
                                    );
                                }
                                ListItem::Task { checked, text } => {
                                    let (box_r, _) = ui.allocate_exact_size(
                                        Vec2::splat(15.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().rect_stroke(
                                        box_r.shrink(1.0),
                                        CornerRadius::same(3),
                                        Stroke::new(
                                            1.0_f32,
                                            if checked { p.acc2_32() } else { p.line32() },
                                        ),
                                        egui::StrokeKind::Inside,
                                    );
                                    if checked {
                                        ui.painter().rect_filled(
                                            box_r.shrink(4.0),
                                            CornerRadius::same(1),
                                            p.acc2_32(),
                                        );
                                    }
                                    render_inline_ui(
                                        ui,
                                        &text,
                                        13.8,
                                        false,
                                        p.fg32(),
                                        p,
                                        &mut open_url,
                                    );
                                }
                            }
                        });
                    }
                }
                MdBlock::OrderedList(items) => {
                    for (n, t) in items.into_iter().enumerate() {
                        ui.horizontal_top(|ui| {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(format!("{}.", n + 1))
                                    .size(13.5)
                                    .color(p.mute32()),
                            );
                            render_inline_ui(ui, &t, 13.8, false, p.fg32(), p, &mut open_url);
                        });
                    }
                }
                MdBlock::Table {
                    headers,
                    aligns,
                    rows,
                } => {
                    let ncols = headers.len().max(1);
                    let mut col_widths = vec![88.0_f32; ncols];
                    for (c, h) in headers.iter().enumerate() {
                        let job = build_inline_job(h, 13.0, true, p.fg32(), p);
                        let g = ui.painter().layout_job(job);
                        col_widths[c] = col_widths[c].max((g.size().x + 22.0).clamp(88.0, 320.0));
                    }
                    for row in &rows {
                        for (c, cell) in row.iter().enumerate().take(ncols) {
                            let job = build_inline_job(cell, 13.0, false, p.fg32(), p);
                            let g = ui.painter().layout_job(job);
                            col_widths[c] =
                                col_widths[c].max((g.size().x + 22.0).clamp(88.0, 340.0));
                        }
                    }
                    let spacing_x = 12.0_f32;
                    let inner_pad_x = 10.0_f32;
                    let avail_w = (ui.available_width() - inner_pad_x * 2.0 - 4.0).max(200.0);
                    let total_w: f32 =
                        col_widths.iter().sum::<f32>() + spacing_x * ncols.saturating_sub(1) as f32;
                    if total_w < avail_w && ncols > 0 {
                        let extra = (avail_w - total_w) / ncols as f32;
                        for w in &mut col_widths {
                            *w += extra;
                        }
                    }

                    let mut render_table_rows = |ui: &mut egui::Ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            // Header row
                            let hdr_resp = Frame::new()
                                .fill(p.bg2_32())
                                .inner_margin(Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = spacing_x;
                                        for (c, h) in headers.iter().enumerate() {
                                            let col_w = col_widths[c];
                                            let cell_align = match aligns.get(c).copied().flatten()
                                            {
                                                Some(TableAlign::Center) => Align::Center,
                                                Some(TableAlign::Right) => Align::Max,
                                                _ => Align::LEFT,
                                            };
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(col_w, 18.0),
                                                Layout::top_down(cell_align),
                                                |ui| {
                                                    ui.set_min_width(col_w);
                                                    ui.set_max_width(col_w);
                                                    render_inline_ui(
                                                        ui,
                                                        h,
                                                        13.0,
                                                        true,
                                                        p.fg32(),
                                                        p,
                                                        &mut open_url,
                                                    );
                                                },
                                            );
                                        }
                                    });
                                });
                            let hr = hdr_resp.response.rect;
                            ui.painter().line_segment(
                                [
                                    egui::Pos2::new(hr.left(), hr.bottom()),
                                    egui::Pos2::new(hr.right(), hr.bottom()),
                                ],
                                Stroke::new(1.0_f32, p.line32()),
                            );

                            // Body rows
                            for (r_idx, row) in rows.iter().enumerate() {
                                let row_fill = if r_idx % 2 == 1 {
                                    p.bg2_32()
                                } else {
                                    Color32::TRANSPARENT
                                };
                                let row_resp = Frame::new()
                                    .fill(row_fill)
                                    .inner_margin(Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = spacing_x;
                                            for (c, cell) in row.iter().enumerate() {
                                                let col_w =
                                                    col_widths.get(c).copied().unwrap_or(140.0);
                                                let cell_align =
                                                    match aligns.get(c).copied().flatten() {
                                                        Some(TableAlign::Center) => Align::Center,
                                                        Some(TableAlign::Right) => Align::Max,
                                                        _ => Align::LEFT,
                                                    };
                                                ui.allocate_ui_with_layout(
                                                    Vec2::new(col_w, 18.0),
                                                    Layout::top_down(cell_align),
                                                    |ui| {
                                                        ui.set_min_width(col_w);
                                                        ui.set_max_width(col_w);
                                                        render_inline_ui(
                                                            ui,
                                                            cell,
                                                            13.0,
                                                            false,
                                                            p.fg32(),
                                                            p,
                                                            &mut open_url,
                                                        );
                                                    },
                                                );
                                            }
                                        });
                                    });
                                if r_idx + 1 < rows.len() {
                                    let rr = row_resp.response.rect;
                                    ui.painter().line_segment(
                                        [
                                            egui::Pos2::new(rr.left(), rr.bottom()),
                                            egui::Pos2::new(rr.right(), rr.bottom()),
                                        ],
                                        Stroke::new(
                                            1.0_f32,
                                            Color32::from_rgba_unmultiplied(
                                                p.line.r, p.line.g, p.line.b, 95,
                                            ),
                                        ),
                                    );
                                }
                            }
                        });
                    };

                    Frame::new()
                        .stroke(Stroke::new(1.0_f32, p.line32()))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::ZERO)
                        .show(ui, |ui| {
                            if total_w > avail_w {
                                egui::ScrollArea::horizontal()
                                    .id_salt(("md_tbl", idx))
                                    .show(ui, |ui| render_table_rows(ui));
                            } else {
                                render_table_rows(ui);
                            }
                        });
                }
                MdBlock::Paragraph(text) => {
                    render_inline_ui(ui, &text, 13.8, false, p.fg32(), p, &mut open_url);
                }
            }
        }
    });

    open_url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_tables_code_and_blocks_unsafe_links() {
        let md = "# Oxidite\n\nUse `oxidited` **now** [site](https://example.com) and [bad](javascript:alert(1)).\n\n| A | B |\n| :--- | ---: |\n| x | 1 |\n";
        let blocks = parse_blocks(md);
        assert!(matches!(blocks[0], MdBlock::Heading { level: 1, .. }));
        assert!(matches!(blocks[1], MdBlock::Paragraph(_)));
        assert!(matches!(blocks[2], MdBlock::Table { .. }));

        let segs = parse_inline("[ok](https://example.com) [no](javascript:alert(1))");
        assert!(segs.iter().any(|s| matches!(s, InlineSeg::Link { .. })));
        assert!(!segs.iter().any(|s| match s {
            InlineSeg::Link { url, .. } => url.starts_with("javascript:"),
            _ => false,
        }));
    }

    #[test]
    fn parses_markdown_and_html_images_and_cleans_wrapper_tags() {
        let md = "# Title\n\n![Terminal](docs/assets/terminal.png)\n\n<details>\n<summary><strong>Install</strong></summary>\n<table><tr><td><img src=\"docs/assets/mobile.jpg\" alt=\"Mobile\" width=\"200\"></td></tr></table>\n</details>\nPress <kbd>Ctrl+K</kbd>\n";
        let blocks = parse_blocks(md);
        assert!(blocks.iter().any(|b| matches!(
            b,
            MdBlock::Image { alt, src } if alt == "Terminal" && src == "docs/assets/terminal.png"
        )));
        assert!(blocks.iter().any(|b| matches!(
            b,
            MdBlock::Image { alt, src } if alt == "Mobile" && src == "docs/assets/mobile.jpg"
        )));
        assert!(!blocks.iter().any(|b| match b {
            MdBlock::Paragraph(t) => t.contains("<details>") || t.contains("<table>"),
            _ => false,
        }));
        let segs = parse_inline("Press <kbd>Ctrl+K</kbd>");
        assert!(
            segs.iter()
                .any(|s| matches!(s, InlineSeg::Code(c) if c == "Ctrl+K"))
        );
    }

    #[test]
    fn resolves_relative_image_paths_and_blocks_url_schemes() {
        assert_eq!(
            resolve_local_image_path(
                "C:\\Work\\Projects\\Oxidite\\README.md",
                "docs/assets/terminal.png"
            )
            .as_deref(),
            Some("C:/Work/Projects/Oxidite/docs/assets/terminal.png")
        );
        assert_eq!(
            resolve_local_image_path("/repo/docs/guide.md", "../assets/pic.jpeg?raw=1#top")
                .as_deref(),
            Some("/repo/assets/pic.jpeg")
        );
        assert_eq!(
            resolve_local_image_path("README.md", "https://evil.test/x.png"),
            None
        );
        assert_eq!(
            resolve_local_image_path("README.md", "javascript:alert(1)"),
            None
        );
    }

    #[test]
    fn strip_vs16_and_local_fallback_respect_roots() {
        assert_eq!(strip_vs16("⚠️"), "⚠");
        let base = std::env::temp_dir().join(format!("oxidite-md-fb-{}", std::process::id()));
        let inside = base.join("ws");
        let outside = base.join("other");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let ok_img = inside.join("shot.png");
        let bad_img = outside.join("secret.png");
        std::fs::write(&ok_img, [0x89, b'P', b'N', b'G']).unwrap();
        std::fs::write(&bad_img, [0x89, b'P', b'N', b'G']).unwrap();

        let root_str = inside.to_string_lossy().into_owned();
        assert!(read_local_image_fallback(&ok_img.to_string_lossy(), &[&root_str]).is_some());
        assert!(read_local_image_fallback(&bad_img.to_string_lossy(), &[&root_str]).is_none());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn parses_non_ascii_badge_links_without_utf8_offset_mismatch() {
        let segs = parse_inline("[![café ☕](https://a.example/img.png)](https://b.example/p) ok");
        assert!(segs.iter().any(|s| matches!(
            s,
            InlineSeg::Link { label, url }
                if label == "café ☕" && url == "https://b.example/p"
        )));
        assert!(
            segs.iter()
                .any(|s| matches!(s, InlineSeg::Plain(t) if t == " ok"))
        );
    }
}
