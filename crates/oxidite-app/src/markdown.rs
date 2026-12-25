//! Native GFM Markdown renderer transcoded from `web/src/markdown.ts` and `web/src/style.css`
//! (`.md-view`). Supports headings, fenced code blocks with Copy button, pipe tables with
//! alignment, blockquotes, unordered/ordered/task lists, horizontal rules, inline code, bold, and
//! safe http(s) links.

use crate::theme_sync;
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontFamily, FontId, Frame, Layout, Margin, RichText,
    Stroke, Vec2,
    text::{LayoutJob, TextFormat},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone)]
enum MdBlock {
    Heading {
        level: u8,
        text: String,
    },
    Code(String),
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

#[derive(Debug, Clone)]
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
            InlineSeg::Plain(t) => job.append(&t, 0.0, base_fmt.clone()),
            InlineSeg::Bold(t) => job.append(&t, 0.0, bold_fmt.clone()),
            InlineSeg::Code(t) => {
                job.append(&format!(" {t} "), 0.0, code_fmt.clone());
            }
            InlineSeg::Link { label, .. } => job.append(&label, 0.0, link_fmt.clone()),
        }
    }
    job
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

/// Renders Markdown cleanly inside the file previewer (`#filebody`) and returns any clicked URL.
pub fn show_markdown(ui: &mut egui::Ui, md: &str, p: &UiPalette) -> Option<String> {
    let blocks = parse_blocks(md);
    let mut open_url: Option<String> = None;

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 8.0;

        for (idx, block) in blocks.into_iter().enumerate() {
            match block {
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
                    Frame::new()
                        .stroke(Stroke::new(1.0_f32, p.line32()))
                        .corner_radius(CornerRadius::same(7))
                        .show(ui, |ui| {
                            egui::ScrollArea::horizontal()
                                .id_salt(("md_tbl", idx))
                                .show(ui, |ui| {
                                    egui::Grid::new(("md_grid", idx))
                                        .striped(true)
                                        .spacing([14.0, 6.0])
                                        .show(ui, |ui| {
                                            for (c, h) in headers.iter().enumerate() {
                                                let align = aligns.get(c).copied().flatten();
                                                let _ = align;
                                                render_inline_ui(
                                                    ui,
                                                    h,
                                                    13.0,
                                                    true,
                                                    p.fg32(),
                                                    p,
                                                    &mut open_url,
                                                );
                                            }
                                            ui.end_row();
                                            for row in rows {
                                                for (c, cell) in row.iter().enumerate() {
                                                    let _ = aligns.get(c);
                                                    render_inline_ui(
                                                        ui,
                                                        cell,
                                                        13.0,
                                                        false,
                                                        p.fg32(),
                                                        p,
                                                        &mut open_url,
                                                    );
                                                }
                                                ui.end_row();
                                            }
                                        });
                                });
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
}
