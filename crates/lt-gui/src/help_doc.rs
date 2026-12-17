//! The Help pages: a fixed Markdown subset, the table of pages and images
//! compiled into the program, and the checks that keep them consistent.
//!
//! The pages are Markdown files in `crates/lt-gui/help/`, listed in order in
//! `help/index.txt` (`id | Title`, one per line). They are the only source of
//! help text: the Help tab draws them and `cargo xtask guide` builds the user
//! guide from the same files. Images are PNG files in `help/img/`, produced
//! by `cargo xtask screenshots`.
//!
//! # The subset
//!
//! Headings (`#` for the page title, `##` and `###`), paragraphs, bullet
//! lists (`- `), numbered lists (`1. `), block quotes (`> `, used for safety
//! notes), fenced code blocks, tables, and images on a line of their own
//! (`![alt](name)`). Inline: `**bold**`, `` `code` `` and links to other
//! pages (`[text](help:page-id)`). Lists are one level deep, a list item may
//! continue on lines indented by two spaces. Anything else is an error, so
//! that a file cannot say something the program does not draw: raw HTML,
//! outside links (the program makes no network access), nested lists,
//! italics, and a stray `*`. Write `<name>` inside a code span.

/// The ordered list of pages: `id | Title`, one per line.
pub const INDEX: &str = include_str!("../help/index.txt");

/// The Markdown of each page, by id.
pub static PAGE_SOURCES: &[(&str, &str)] = &[
    ("overview", include_str!("../help/overview.md")),
    ("first-steps", include_str!("../help/first-steps.md")),
    ("data", include_str!("../help/data.md")),
    ("trend", include_str!("../help/trend.md")),
    ("health", include_str!("../help/health.md")),
    ("test", include_str!("../help/test.md")),
    ("model", include_str!("../help/model.md")),
    ("tune", include_str!("../help/tune.md")),
    ("feedforward", include_str!("../help/feedforward.md")),
    ("verify", include_str!("../help/verify.md")),
    ("report", include_str!("../help/report.md")),
    ("settings", include_str!("../help/settings.md")),
    (
        "troubleshooting",
        include_str!("../help/troubleshooting.md"),
    ),
    ("cli", include_str!("../help/cli.md")),
    ("glossary", include_str!("../help/glossary.md")),
];

/// The PNG bytes of each screenshot, by name.
pub static IMAGE_BYTES: &[(&str, &[u8])] = &[
    ("open-dialog", include_bytes!("../help/img/open-dialog.png")),
    (
        "connect-dialog",
        include_bytes!("../help/img/connect-dialog.png"),
    ),
    (
        "settings-dialog",
        include_bytes!("../help/img/settings-dialog.png"),
    ),
    ("overview", include_bytes!("../help/img/overview.png")),
    ("trend", include_bytes!("../help/img/trend.png")),
    ("model", include_bytes!("../help/img/model.png")),
    ("tune", include_bytes!("../help/img/tune.png")),
    ("feedforward", include_bytes!("../help/img/feedforward.png")),
    ("health", include_bytes!("../help/img/health.png")),
    ("test", include_bytes!("../help/img/test.png")),
    ("verify", include_bytes!("../help/img/verify.png")),
    ("report", include_bytes!("../help/img/report.png")),
];

/// Piece of text inside a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span {
    /// Plain text.
    Text(String),
    /// Bold text.
    Bold(String),
    /// Inline code.
    Code(String),
    /// A link to another page.
    Link {
        /// The words shown.
        label: String,
        /// The page id.
        page: String,
    },
}

/// One block of a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// A heading of level 1 to 3.
    Heading {
        /// 1 is the page title.
        level: u8,
        /// The text.
        text: String,
    },
    /// A paragraph.
    Paragraph(Vec<Span>),
    /// A bullet list.
    Bullets(Vec<Vec<Span>>),
    /// A numbered list.
    Numbered(Vec<Vec<Span>>),
    /// A note set apart from the text.
    Quote(Vec<Span>),
    /// A code block.
    Code(String),
    /// A table.
    Table {
        /// The header cells.
        header: Vec<Vec<Span>>,
        /// The body rows.
        rows: Vec<Vec<Vec<Span>>>,
    },
    /// A screenshot.
    Image {
        /// The image name (a key of [`IMAGE_BYTES`]).
        name: String,
        /// What the picture shows.
        alt: String,
    },
}

/// An entry of [`INDEX`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// The page id (the file name without `.md`).
    pub id: &'static str,
    /// The title in the contents list.
    pub title: &'static str,
}

/// A page ready to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// The page id.
    pub id: &'static str,
    /// The title in the contents list.
    pub title: &'static str,
    /// The content.
    pub blocks: Vec<Block>,
}

/// The pages in the order of [`INDEX`].
pub fn entries() -> Vec<Entry> {
    INDEX
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let (id, title) = l.split_once('|')?;
            Some(Entry {
                id: id.trim(),
                title: title.trim(),
            })
        })
        .collect()
}

/// The Markdown of page `id`.
pub fn source_of(id: &str) -> Option<&'static str> {
    PAGE_SOURCES.iter().find(|(i, _)| *i == id).map(|(_, s)| *s)
}

/// The PNG bytes of image `name`.
pub fn image_bytes(name: &str) -> Option<&'static [u8]> {
    IMAGE_BYTES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, b)| *b)
}

/// Parses every page. A page that cannot be parsed shows the reason instead
/// (the tests make sure that none does).
pub fn load() -> Vec<Page> {
    entries()
        .into_iter()
        .map(|e| {
            let blocks = match source_of(e.id).map(parse) {
                Some(Ok(b)) => b,
                Some(Err(err)) => vec![Block::Paragraph(vec![Span::Text(format!(
                    "This page cannot be shown: {err}"
                ))])],
                None => vec![Block::Paragraph(vec![Span::Text(
                    "This page is missing.".into(),
                )])],
            };
            Page {
                id: e.id,
                title: e.title,
                blocks,
            }
        })
        .collect()
}

/// The names of the images a page shows.
pub fn images_of(blocks: &[Block]) -> Vec<&str> {
    blocks
        .iter()
        .filter_map(|b| match b {
            Block::Image { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect()
}

/// The ids of the pages a page links to (used by the tests).
#[cfg(test)]
pub fn links_of(blocks: &[Block]) -> Vec<&str> {
    fn spans<'a>(s: &'a [Span], out: &mut Vec<&'a str>) {
        for x in s {
            if let Span::Link { page, .. } = x {
                out.push(page);
            }
        }
    }
    let mut out = Vec::new();
    for b in blocks {
        match b {
            Block::Paragraph(s) | Block::Quote(s) => spans(s, &mut out),
            Block::Bullets(items) | Block::Numbered(items) => {
                items.iter().for_each(|i| spans(i, &mut out));
            }
            Block::Table { header, rows } => {
                header.iter().for_each(|c| spans(c, &mut out));
                rows.iter().flatten().for_each(|c| spans(c, &mut out));
            }
            _ => {}
        }
    }
    out
}

/// All the plain text of a page, for checks on what it says.
#[cfg(test)]
pub fn text_of(blocks: &[Block]) -> String {
    fn spans(s: &[Span], out: &mut String) {
        for x in s {
            match x {
                Span::Text(t) | Span::Bold(t) | Span::Code(t) => out.push_str(t),
                Span::Link { label, .. } => out.push_str(label),
            }
        }
        out.push(' ');
    }
    let mut out = String::new();
    for b in blocks {
        match b {
            Block::Heading { text, .. } => {
                out.push_str(text);
                out.push(' ');
            }
            Block::Paragraph(s) | Block::Quote(s) => spans(s, &mut out),
            Block::Bullets(items) | Block::Numbered(items) => {
                items.iter().for_each(|i| spans(i, &mut out));
            }
            Block::Code(c) => {
                out.push_str(c);
                out.push(' ');
            }
            Block::Table { header, rows } => {
                header.iter().for_each(|c| spans(c, &mut out));
                rows.iter().flatten().for_each(|c| spans(c, &mut out));
            }
            Block::Image { alt, .. } => {
                out.push_str(alt);
                out.push(' ');
            }
        }
    }
    out
}

/// Parses the inline markup of `text`.
pub fn parse_spans(text: &str) -> Result<Vec<Span>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<Span> = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<Span>| {
        if !cur.is_empty() {
            out.push(Span::Text(std::mem::take(cur)));
        }
    };
    let find = |from: usize, pat: &[char]| -> Option<usize> {
        (from..chars.len().saturating_sub(pat.len() - 1)).find(|&i| chars[i..i + pat.len()] == *pat)
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' => {
                let Some(&n) = chars.get(i + 1) else {
                    return Err("a backslash at the end of a line".into());
                };
                cur.push(n);
                i += 2;
            }
            '`' => {
                let end = find(i + 1, &['`']).ok_or("a code span is not closed")?;
                flush(&mut cur, &mut out);
                out.push(Span::Code(chars[i + 1..end].iter().collect()));
                i = end + 1;
            }
            '*' => {
                if chars.get(i + 1) != Some(&'*') {
                    return Err("a single `*` (only **bold** is supported)".into());
                }
                let end = find(i + 2, &['*', '*']).ok_or("bold text is not closed")?;
                flush(&mut cur, &mut out);
                out.push(Span::Bold(chars[i + 2..end].iter().collect()));
                i = end + 2;
            }
            '[' => {
                let close = find(i + 1, &[']', '(']).ok_or("a link has no `](`")?;
                let end = find(close + 2, &[')']).ok_or("a link is not closed")?;
                let label: String = chars[i + 1..close].iter().collect();
                let target: String = chars[close + 2..end].iter().collect();
                let Some(page) = target.strip_prefix("help:") else {
                    return Err(format!(
                        "the link '{target}' is not a Help page (write help:page-id)"
                    ));
                };
                if label.is_empty() || page.is_empty() {
                    return Err("an empty link".into());
                }
                flush(&mut cur, &mut out);
                out.push(Span::Link {
                    label,
                    page: page.to_owned(),
                });
                i = end + 1;
            }
            '<' => {
                if chars
                    .get(i + 1)
                    .is_some_and(|n| n.is_ascii_alphabetic() || *n == '/' || *n == '!')
                {
                    return Err("raw HTML (put <name> in a code span)".into());
                }
                cur.push(c);
                i += 1;
            }
            _ => {
                cur.push(c);
                i += 1;
            }
        }
    }
    flush(&mut cur, &mut out);
    Ok(out)
}

fn split_cells(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut esc = false;
    for c in t.chars() {
        if esc {
            // Keep the escape: parse_spans removes it.
            cur.push('\\');
            cur.push(c);
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == '|' {
            cells.push(cur.trim().to_owned());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    cells.push(cur.trim().to_owned());
    cells
}

fn is_separator(line: &str) -> bool {
    let cells = split_cells(line);
    !cells.is_empty()
        && cells
            .iter()
            .all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':'))
}

fn numbered_marker(line: &str) -> Option<&str> {
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    line[digits..].strip_prefix(". ")
}

fn starts_block(line: &str) -> bool {
    line.starts_with('#')
        || line.starts_with("```")
        || line.starts_with("- ")
        || line.starts_with("> ")
        || line.starts_with('|')
        || line.starts_with("![")
        || numbered_marker(line).is_some()
}

/// Parses a page.
pub fn parse(src: &str) -> Result<Vec<Block>, String> {
    let lines: Vec<&str> = src.lines().map(str::trim_end).collect();
    let mut out = Vec::new();
    let mut i = 0;
    let at = |n: usize, e: String| format!("line {}: {e}", n + 1);
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        if line.starts_with("```") {
            let mut code = Vec::new();
            i += 1;
            loop {
                let Some(l) = lines.get(i) else {
                    return Err(at(i.saturating_sub(1), "a code block is not closed".into()));
                };
                i += 1;
                if l.starts_with("```") {
                    break;
                }
                code.push(*l);
            }
            out.push(Block::Code(code.join("\n")));
        } else if let Some(rest) = line.strip_prefix('#') {
            let level = 1 + rest.chars().take_while(|c| *c == '#').count();
            if level > 3 {
                return Err(at(i, "a heading deeper than ###".into()));
            }
            let text = rest.trim_start_matches('#');
            let Some(text) = text.strip_prefix(' ') else {
                return Err(at(i, "a heading needs a space after the #".into()));
            };
            out.push(Block::Heading {
                level: level as u8,
                text: text.trim().to_owned(),
            });
            i += 1;
        } else if let Some(img) = line.strip_prefix("![") {
            let (alt, rest) = img
                .split_once("](")
                .ok_or_else(|| at(i, "an image has no `](`".into()))?;
            let name = rest
                .strip_suffix(')')
                .ok_or_else(|| at(i, "an image is not closed or has text after it".into()))?;
            if name.is_empty() || name.contains(['/', '\\', ':', '.']) {
                return Err(at(i, format!("'{name}' is not an image name")));
            }
            out.push(Block::Image {
                name: name.to_owned(),
                alt: alt.to_owned(),
            });
            i += 1;
        } else if line.starts_with("> ") {
            let mut text = Vec::new();
            while let Some(l) = lines.get(i).and_then(|l| l.strip_prefix("> ")) {
                text.push(l.trim());
                i += 1;
            }
            out.push(Block::Quote(
                parse_spans(&text.join(" ")).map_err(|e| at(i - 1, e))?,
            ));
        } else if line.starts_with('|') {
            let start = i;
            let mut rows = Vec::new();
            while lines.get(i).is_some_and(|l| l.starts_with('|')) {
                rows.push(lines[i]);
                i += 1;
            }
            if rows.len() < 2 || !is_separator(rows[1]) {
                return Err(at(
                    start,
                    "a table needs a header and a `|---|` line".into(),
                ));
            }
            let cells = |row: &str, n: usize| -> Result<Vec<Vec<Span>>, String> {
                split_cells(row)
                    .iter()
                    .map(|c| parse_spans(c).map_err(|e| at(n, e)))
                    .collect()
            };
            let header = cells(rows[0], start)?;
            let mut body = Vec::new();
            for (k, r) in rows.iter().enumerate().skip(2) {
                let row = cells(r, start + k)?;
                if row.len() != header.len() {
                    return Err(at(
                        start + k,
                        format!("{} cells, the header has {}", row.len(), header.len()),
                    ));
                }
                body.push(row);
            }
            out.push(Block::Table { header, rows: body });
        } else if line.starts_with("- ") || numbered_marker(line).is_some() {
            let bullets = line.starts_with("- ");
            let mut items: Vec<Vec<Span>> = Vec::new();
            let mut cur = String::new();
            let mut first = i;
            while let Some(l) = lines.get(i) {
                let item = if bullets {
                    l.strip_prefix("- ")
                } else {
                    numbered_marker(l)
                };
                if let Some(text) = item {
                    if !cur.is_empty() {
                        items.push(parse_spans(&cur).map_err(|e| at(first, e))?);
                    }
                    cur = text.trim().to_owned();
                    first = i;
                } else if l.starts_with("  ") && !l.trim().is_empty() {
                    let t = l.trim();
                    if t.starts_with("- ") || numbered_marker(t).is_some() {
                        return Err(at(i, "a nested list".into()));
                    }
                    cur.push(' ');
                    cur.push_str(t);
                } else {
                    break;
                }
                i += 1;
            }
            items.push(parse_spans(&cur).map_err(|e| at(first, e))?);
            out.push(if bullets {
                Block::Bullets(items)
            } else {
                Block::Numbered(items)
            });
        } else {
            let start = i;
            let mut text = Vec::new();
            while let Some(l) = lines.get(i) {
                if l.trim().is_empty() || (i > start && starts_block(l)) {
                    break;
                }
                text.push(l.trim());
                i += 1;
            }
            out.push(Block::Paragraph(
                parse_spans(&text.join(" ")).map_err(|e| at(start, e))?,
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Span {
        Span::Text(s.into())
    }

    #[test]
    fn the_subset_parses() {
        let src = "# Title\n\nA **bold** word, `code` and a [link](help:tune).\nSecond line.\n\n\
                   ## Steps\n\n1. First\n   continued\n2. Second\n\n- one\n- two\n\n\
                   > Careful.\n\n| A | B |\n|---|---|\n| x | `y` |\n\n![A picture](trend)\n\n```\nlet x = 1;\n```\n";
        let b = parse(src).unwrap();
        assert_eq!(
            b[0],
            Block::Heading {
                level: 1,
                text: "Title".into()
            }
        );
        assert_eq!(
            b[1],
            Block::Paragraph(vec![
                text("A "),
                Span::Bold("bold".into()),
                text(" word, "),
                Span::Code("code".into()),
                text(" and a "),
                Span::Link {
                    label: "link".into(),
                    page: "tune".into()
                },
                text(". Second line."),
            ])
        );
        assert!(matches!(&b[3], Block::Numbered(items) if items.len() == 2));
        assert_eq!(
            b[3],
            Block::Numbered(vec![vec![text("First continued")], vec![text("Second")]])
        );
        assert!(matches!(&b[4], Block::Bullets(items) if items.len() == 2));
        assert!(matches!(&b[5], Block::Quote(_)));
        assert!(matches!(&b[6], Block::Table { rows, .. } if rows.len() == 1));
        assert_eq!(
            b[7],
            Block::Image {
                name: "trend".into(),
                alt: "A picture".into()
            }
        );
        assert_eq!(b[8], Block::Code("let x = 1;".into()));
    }

    #[test]
    fn what_the_program_cannot_draw_is_an_error() {
        for (src, why) in [
            ("A [site](https://example.org).", "not a Help page"),
            ("Some <b>html</b>.", "raw HTML"),
            ("- a\n  - nested", "nested"),
            ("An *italic* word.", "single"),
            ("#### Deep", "deeper"),
            ("#Title", "space"),
            ("```\nopen", "not closed"),
            ("A `code", "not closed"),
            ("| a |\n| b |", "header"),
            ("| a | b |\n|---|---|\n| x |", "cells"),
            ("![x](dir/name)", "not an image name"),
        ] {
            let e = parse(src).unwrap_err();
            assert!(e.contains(why), "{src:?}: {e}");
        }
    }

    #[test]
    fn escapes_and_angle_brackets_in_code_are_text() {
        let b = parse("Use `<loop>.pv` for a 3 < 4 case, and a \\| bar.").unwrap();
        assert_eq!(
            b[0],
            Block::Paragraph(vec![
                text("Use "),
                Span::Code("<loop>.pv".into()),
                text(" for a 3 < 4 case, and a | bar."),
            ])
        );
        let t = parse("| a \\| b | c |\n|---|---|\n| 1 | 2 |").unwrap();
        assert!(matches!(&t[0], Block::Table { header, .. } if header[0] == vec![text("a | b")]));
    }

    // The checks below are about the files that are compiled in.

    fn dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("help")
    }

    #[test]
    fn the_index_the_table_and_the_folder_agree() {
        let ids: Vec<&str> = entries().iter().map(|e| e.id).collect();
        let table: Vec<&str> = PAGE_SOURCES.iter().map(|(i, _)| *i).collect();
        assert_eq!(ids, table, "index.txt and PAGE_SOURCES differ (order too)");
        let mut files: Vec<String> = std::fs::read_dir(dir())
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.strip_suffix(".md").map(str::to_owned)
            })
            .collect();
        files.sort();
        let mut want: Vec<String> = ids.iter().map(|s| (*s).to_owned()).collect();
        want.sort();
        assert_eq!(
            files, want,
            "a page file is not in the index, or the reverse"
        );
        for e in entries() {
            assert!(!e.title.is_empty(), "{}", e.id);
            let on_disk = std::fs::read_to_string(dir().join(format!("{}.md", e.id))).unwrap();
            assert_eq!(Some(on_disk.as_str()), source_of(e.id), "{} is stale", e.id);
        }
    }

    #[test]
    fn every_page_parses_and_starts_with_its_title() {
        for e in entries() {
            let blocks = parse(source_of(e.id).unwrap_or_default())
                .unwrap_or_else(|err| panic!("{}: {err}", e.id));
            assert!(
                matches!(blocks.first(), Some(Block::Heading { level: 1, .. })),
                "{}: no title",
                e.id
            );
            if let Some(Block::Heading { text, .. }) = blocks.first() {
                assert_eq!(
                    text, e.title,
                    "{}: the heading and the contents differ",
                    e.id
                );
            }
            let h1 = blocks
                .iter()
                .filter(|b| matches!(b, Block::Heading { level: 1, .. }))
                .count();
            assert_eq!(h1, 1, "{}: one # heading only", e.id);
        }
    }

    #[test]
    fn links_and_images_resolve_and_nothing_is_unused() {
        let pages = load();
        let ids: Vec<&str> = pages.iter().map(|p| p.id).collect();
        let mut used = Vec::new();
        for p in &pages {
            for l in links_of(&p.blocks) {
                assert!(ids.contains(&l), "{}: link to missing page '{l}'", p.id);
            }
            for n in images_of(&p.blocks) {
                assert!(
                    image_bytes(n).is_some(),
                    "{}: image '{n}' is not in IMAGE_BYTES",
                    p.id
                );
                used.push(n.to_owned());
            }
        }
        for (name, bytes) in IMAGE_BYTES {
            assert!(used.iter().any(|u| u == name), "image '{name}' is unused");
            assert!(
                bytes.starts_with(&[0x89, b'P', b'N', b'G']),
                "{name}: not a PNG"
            );
        }
        // The files in help/img are exactly the table.
        let mut files: Vec<String> = std::fs::read_dir(dir().join("img"))
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.strip_suffix(".png").map(str::to_owned)
            })
            .collect();
        files.sort();
        let mut want: Vec<String> = IMAGE_BYTES.iter().map(|(n, _)| (*n).to_owned()).collect();
        want.sort();
        assert_eq!(files, want, "help/img and IMAGE_BYTES differ");
    }

    #[test]
    fn the_numbers_in_the_pages_are_the_numbers_in_the_code() {
        use crate::settings::{MAX_BUFFER_HOURS, Settings};
        use lt_comms::cip::{DEFAULT_POLL_S, MAX_REQUESTS_PER_S, MIN_POLL_S};
        use lt_diag::verify::VerifyThresholds;
        use lt_tuning::feedforward::FeedforwardOptions;
        use lt_tuning::robust::{MAX_MS, MIN_GM, MIN_PM_DEG};
        let src = |id: &str| source_of(id).unwrap_or_default();
        let has = |id: &str, text: String| {
            assert!(
                src(id).contains(&text),
                "{id}: the page does not say '{text}'"
            );
        };

        has(
            "tune",
            format!(
                "gain margin at least {MIN_GM:.1}, phase margin at least {MIN_PM_DEG:.0}° and peak sensitivity Ms at most {MAX_MS:.1}"
            ),
        );
        let s = Settings::default();
        let e = s.envelope;
        assert_eq!(
            e.gain_pct, e.tau_pct,
            "the Tune page says one number for K and tau"
        );
        has(
            "tune",
            format!(
                "the gain and the time constant ±{:.0} % and the dead time ±{:.0} %",
                e.gain_pct, e.theta_pct
            ),
        );
        has(
            "settings",
            format!(
                "The defaults are {:.0} %, {:.0} % and {:.0} %",
                e.gain_pct, e.tau_pct, e.theta_pct
            ),
        );
        has(
            "settings",
            format!(
                "{:.0} hours by default, at most {:.0} hours",
                s.buffer_hours, MAX_BUFFER_HOURS
            ),
        );
        has(
            "settings",
            format!("The default is {:.0} %", s.settle_band_pct),
        );
        has(
            "trend",
            format!(
                "The buffer keeps {:.0} hours of data by default",
                s.buffer_hours
            ),
        );
        has("trend", format!("to at most {MAX_BUFFER_HOURS:.0} hours"));

        let v = VerifyThresholds::default();
        for (name, value) in [
            ("nrmse_good", v.nrmse_good),
            ("nrmse_poor", v.nrmse_poor),
            ("speed_ratio", v.speed_ratio),
            ("min_step_to_noise", v.min_step_to_noise),
            ("overshoot_diff_pct", v.overshoot_diff_pct),
            ("verify_min_step_pct", s.verify_min_step_pct),
        ] {
            has("verify", format!("| `{name}` | {value} |"));
        }
        has(
            "verify",
            format!(
                "first setpoint step of at least {:.0} %",
                s.verify_min_step_pct
            ),
        );
        has(
            "verify",
            format!("from 1/{} to {}", v.speed_ratio, v.speed_ratio),
        );

        has(
            "data",
            format!(
                "The default is {:.0} ms and the least is {:.0} ms",
                DEFAULT_POLL_S * 1000.0,
                MIN_POLL_S * 1000.0
            ),
        );
        has(
            "data",
            format!("At most {MAX_REQUESTS_PER_S:.0} requests per second"),
        );

        let ff = FeedforwardOptions::default();
        has(
            "feedforward",
            format!(
                "The lead and lag ratio limit of {} and the starting fraction of {}",
                ff.max_lead_lag_ratio, ff.start_fraction
            ),
        );
        has(
            "feedforward",
            format!("{} of the computed gain", ff.start_fraction),
        );
        let cap = lt_report::analysis::IDENT_CAP;
        has(
            "model",
            format!("more than {} {:03} samples", cap / 1000, cap % 1000),
        );
    }

    #[test]
    fn the_pictures_decode_and_the_pages_are_written() {
        for (name, bytes) in IMAGE_BYTES {
            let d = crate::io::decode_png(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(d.width > 0 && d.height > 0, "{name}");
        }
        for e in entries() {
            let src = source_of(e.id).unwrap_or_default();
            assert!(!src.contains("not written yet"), "{}: still a stub", e.id);
            assert!(
                src.lines().count() >= 12,
                "{}: too short to be a page",
                e.id
            );
        }
    }

    #[test]
    fn help_holds_no_developer_instructions() {
        // Build, test and release notes are for the maintainer, in a file
        // that is not part of the program.
        for e in entries() {
            let t = source_of(e.id).unwrap_or_default().to_lowercase();
            for bad in [
                "cargo", "xtask", "rustc", "rustup", "git ", "cmake", "clippy",
            ] {
                assert!(!t.contains(bad), "{}: developer word '{bad}'", e.id);
            }
        }
    }

    #[test]
    fn pages_hold_no_placeholders_and_no_outside_references() {
        for p in load() {
            let t = text_of(&p.blocks);
            assert!(!t.contains("{{"), "{}: placeholder", p.id);
            for bad in ["http://", "https://", "www."] {
                assert!(!t.contains(bad), "{}: outside reference '{bad}'", p.id);
            }
        }
    }

    #[test]
    fn help_never_says_the_program_writes_to_a_controller() {
        // Only the negated form ("never writes") may name a write.
        for p in load() {
            let t = text_of(&p.blocks).to_lowercase();
            for bad in [
                "can write",
                "will write",
                "writes the gain",
                "write the gains",
                "sends the gains",
                "download to the controller",
            ] {
                assert!(!t.contains(bad), "{}: '{bad}'", p.id);
            }
            let mut rest = t.as_str();
            while let Some(k) = rest.find("writes to") {
                let before = &rest[..k];
                assert!(
                    before.trim_end().ends_with("never"),
                    "{}: 'writes to' without 'never'",
                    p.id
                );
                rest = &rest[k + 9..];
            }
        }
        let overview = text_of(&load().first().map(|p| p.blocks.clone()).unwrap_or_default());
        assert!(overview.contains("never writes to a controller"));
    }
}
