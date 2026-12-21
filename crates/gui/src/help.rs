//! AF-PR3B (review round 2, item 6): the Help tab's content.
//!
//! The documentation lives in `docs/HELP.md` (repo source, shipped,
//! maintainable - edit the file, the tab follows; no compiled-in copy to
//! drift). This module is the tiny parser that turns the file into
//! structured blocks + the pure content gates (the shortcut table is the
//! authoritative in-app list of what the accelerators actually ship).

/// The documentation file, embedded at build time (the same bytes that
/// ship in the release archives' docs, so app and docs cannot disagree).
pub const HELP_MD: &str = include_str!("../../../docs/HELP.md");

/// A run of inline content: plain text, `code` spans, **strong** spans,
/// and links (`<https://...>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seg {
    Text(String),
    Code(String),
    Strong(String),
    /// an autolink: the URL (rendered as a native open-in-browser link)
    Link(String),
}

impl Seg {
    pub fn plain(&self) -> &str {
        match self {
            Seg::Text(t) | Seg::Code(t) | Seg::Strong(t) | Seg::Link(t) => t,
        }
    }
}

/// One parsed block of the help document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    H1(Vec<Seg>),
    H2(Vec<Seg>),
    H3(Vec<Seg>),
    /// a flow paragraph: consecutive prose lines, one block
    Para(Vec<Seg>),
    /// a bullet item
    Bullet(Vec<Seg>),
    /// a table: header row + body rows, cells of inline segments
    Table {
        header: Vec<Vec<Seg>>,
        rows: Vec<Vec<Vec<Seg>>>,
    },
}

/// Inline parse: backtick code, `**strong**`, `<https://...>` autolinks.
pub fn parse_inlines(s: &str) -> Vec<Seg> {
    let mut out = Vec::new();
    let mut text = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '`' => {
                if let Some(rel) = (i + 1..chars.len()).position(|j| chars[j] == '`') {
                    let end = i + 1 + rel; // the closing backtick
                    if !text.is_empty() {
                        out.push(Seg::Text(std::mem::take(&mut text)));
                    }
                    out.push(Seg::Code(chars[i + 1..end].iter().collect()));
                    i = end + 1;
                } else {
                    text.push('`');
                    i += 1;
                }
            }
            '*' if i + 1 < chars.len() && chars[i + 1] == '*' => {
                if let Some(end) = find_double_star(&chars, i + 2) {
                    if !text.is_empty() {
                        out.push(Seg::Text(std::mem::take(&mut text)));
                    }
                    out.push(Seg::Strong(chars[i + 2..end].iter().collect()));
                    i = end + 2;
                } else {
                    text.push('*');
                    i += 1;
                }
            }
            '<' => {
                if let Some(end) = (i..chars.len()).position(|k| chars[k] == '>') {
                    let url: String = chars[i + 1..i + end].iter().collect();
                    if url.starts_with("https://") || url.starts_with("http://") {
                        if !text.is_empty() {
                            out.push(Seg::Text(std::mem::take(&mut text)));
                        }
                        out.push(Seg::Link(url));
                        i += end + 1;
                        continue;
                    }
                }
                text.push('<');
                i += 1;
            }
            c => {
                text.push(c);
                i += 1;
            }
        }
    }
    if !text.is_empty() {
        out.push(Seg::Text(text));
    }
    out
}

fn find_double_star(chars: &[char], from: usize) -> Option<usize> {
    (from..chars.len().saturating_sub(1)).find(|k| chars[*k] == '*' && chars[*k + 1] == '*')
}

/// Parse the help document into blocks. The grammar is the documented
/// subset of Markdown the help file uses: headings (`#`/`##`/`###`),
/// bullets (`- `), tables (GFM pipe rows), and prose paragraphs.
pub fn parse_blocks(md: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut para: Vec<String> = Vec::new();
    let mut table: Vec<Vec<String>> = Vec::new();
    let mut table_sep = false;
    let flush_para = |para: &mut Vec<String>, blocks: &mut Vec<Block>| {
        if !para.is_empty() {
            blocks.push(Block::Para(parse_inlines(&para.join(" "))));
            para.clear();
        }
    };
    let flush_table = |table: &mut Vec<Vec<String>>, sep: &mut bool, blocks: &mut Vec<Block>| {
        if !table.is_empty() {
            let mut rows: Vec<Vec<Vec<Seg>>> = table
                .iter()
                .map(|r| r.iter().map(|c| parse_inlines(c.trim())).collect())
                .collect();
            let header = if *sep { rows.remove(0) } else { Vec::new() };
            blocks.push(Block::Table { header, rows });
            table.clear();
            *sep = false;
        }
    };
    let mut lines = md.lines().peekable();
    while let Some(line) = lines.next() {
        let t = line.trim();
        if t.is_empty() {
            flush_para(&mut para, &mut blocks);
            flush_table(&mut table, &mut table_sep, &mut blocks);
            continue;
        }
        if t.starts_with('|') {
            flush_para(&mut para, &mut blocks);
            let cells: Vec<String> = t
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim().to_string())
                .collect();
            if cells
                .iter()
                .all(|c| c.replace(['-', ':', ' '], "").is_empty())
            {
                table_sep = true; // the header separator row: not data
            } else {
                table.push(cells);
            }
            continue;
        }
        flush_table(&mut table, &mut table_sep, &mut blocks);
        if let Some(rest) = t.strip_prefix("### ") {
            flush_para(&mut para, &mut blocks);
            blocks.push(Block::H3(parse_inlines(rest)));
        } else if let Some(rest) = t.strip_prefix("## ") {
            flush_para(&mut para, &mut blocks);
            blocks.push(Block::H2(parse_inlines(rest)));
        } else if let Some(rest) = t.strip_prefix("# ") {
            flush_para(&mut para, &mut blocks);
            blocks.push(Block::H1(parse_inlines(rest)));
        } else if let Some(rest) = t.strip_prefix("- ") {
            flush_para(&mut para, &mut blocks);
            // Join wrapped Markdown lines before parsing inline spans.
            // A blank line or a new structural block ends the list item.
            let mut item = rest.to_owned();
            while let Some(&next) = lines.peek() {
                let t = next.trim();
                if !(next.starts_with("  ") || next.starts_with('\t'))
                    || t.is_empty()
                    || t.starts_with("- ")
                    || t.starts_with('#')
                    || t.starts_with('|')
                {
                    break;
                }
                item.push(' ');
                item.push_str(t);
                lines.next();
            }
            blocks.push(Block::Bullet(parse_inlines(&item)));
        } else {
            para.push(t.to_string());
        }
    }
    flush_para(&mut para, &mut blocks);
    flush_table(&mut table, &mut table_sep, &mut blocks);
    blocks
}

/// Parse-once: the document is embedded at build time, parsed on first
/// render and cached for the app's lifetime.
pub fn blocks() -> &'static [Block] {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Vec<Block>> = OnceLock::new();
    CACHE.get_or_init(|| parse_blocks(HELP_MD))
}

/// AF-PR3B (item 6 gate): every keyboard shortcut that the accelerator
/// layer ships. The Help table must list ALL of these (the same list the
/// `dispatch_accelerator`/key-handling tests pin).
#[cfg_attr(not(test), allow(dead_code))] // the content gate (test-pinned)
pub const SHIPPED_SHORTCUTS: &[&str] = &[
    "Alt+1",
    "Alt+5",
    "Ctrl+Tab",
    "F5",
    "Ctrl+R",
    "Ctrl+U",
    "Ctrl+Shift+U",
    "Ctrl+F",
    "Ctrl+=",
    "Ctrl+-",
    "Space",
    "Enter",
    "Esc",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v4_continuation_lines_belong_to_their_bullet() {
        let doc = "- **Load project\n  icons** with 'Save'.\n- Check\n  for updates.\n\nNew paragraph\n## Next\n";
        let parsed = parse_blocks(doc);
        assert_eq!(
            parsed,
            vec![
                Block::Bullet(parse_inlines("**Load project icons** with 'Save'.")),
                Block::Bullet(parse_inlines("Check for updates.")),
                Block::Para(parse_inlines("New paragraph")),
                Block::H2(parse_inlines("Next")),
            ]
        );
    }

    #[test]
    fn the_help_document_parses_into_the_documented_sections() {
        let b = blocks();
        let h2: Vec<String> = b
            .iter()
            .filter_map(|x| match x {
                Block::H2(s) => Some(s.iter().map(Seg::plain).collect::<String>()),
                _ => None,
            })
            .collect();
        for want in [
            "Getting started",
            "How the core flows work",
            "Keyboard shortcuts",
            "Project page",
        ] {
            assert!(
                h2.iter().any(|h| h == want),
                "missing section {want}: {h2:?}"
            );
        }
    }

    #[test]
    fn every_shipped_shortcut_is_documented() {
        // the authoritative-copy rule: the Help table lists every shortcut
        // the accelerators implement (each entry appears verbatim in a
        // table cell; cells are code segments after the inline parse)
        let table = blocks()
            .iter()
            .find_map(|x| match x {
                Block::Table { rows, .. } => Some(rows),
                _ => None,
            })
            .expect("the Keyboard shortcuts section carries a table");
        let cells: Vec<String> = table
            .iter()
            .flat_map(|r| r.iter().map(|c| c.iter().map(Seg::plain).collect()))
            .collect();
        for shortcut in SHIPPED_SHORTCUTS {
            assert!(
                cells.iter().any(|c| c.contains(shortcut)),
                "the Help table never lists {shortcut}"
            );
        }
    }

    #[test]
    fn the_shortcut_table_names_the_five_tabs_of_the_shortcut_row() {
        // AF-PR3B (item 6): Alt+1..5 covers the NEW tab order (Help after
        // Log): the table row must name all five tabs
        let table = blocks()
            .iter()
            .find_map(|x| match x {
                Block::Table { rows, .. } => Some(rows),
                _ => None,
            })
            .expect("table");
        let row = table
            .iter()
            .find(|r| {
                r.iter().any(|c| {
                    c.iter()
                        .map(Seg::plain)
                        .collect::<String>()
                        .contains("Alt+1")
                })
            })
            .expect("the Alt+1.. row");
        let text: String = row.iter().flat_map(|c| c.iter().map(Seg::plain)).collect();
        for tab in ["My Addons", "Discover", "Settings", "Log", "Help"] {
            assert!(text.contains(tab), "the tab row misses {tab}: {text}");
        }
    }

    #[test]
    fn the_project_page_links_the_real_repo() {
        let links: Vec<String> = blocks()
            .iter()
            .flat_map(|b| match b {
                Block::Para(segs) | Block::Bullet(segs) => segs.clone(),
                _ => Vec::new(),
            })
            .filter_map(|s| match s {
                Seg::Link(u) => Some(u),
                _ => None,
            })
            .collect();
        assert!(
            links
                .iter()
                .any(|u| u == "https://github.com/Yoremto/Addons-Forever"),
            "no repo link: {links:?}"
        );
    }

    #[test]
    fn inline_markdown_parses_to_segments() {
        assert_eq!(
            parse_inlines("press **Scan** (or `Ctrl+R`)"),
            vec![
                Seg::Text("press ".into()),
                Seg::Strong("Scan".into()),
                Seg::Text(" (or ".into()),
                Seg::Code("Ctrl+R".into()),
                Seg::Text(")".into()),
            ]
        );
        assert_eq!(
            parse_inlines("<https://example.com>"),
            vec![Seg::Link("https://example.com".into())]
        );
    }

    #[test]
    fn tables_parse_header_and_body() {
        let b = parse_blocks("| a | b |\n| --- | --- |\n| 1 | 2 |\n");
        match &b[0] {
            Block::Table { header, rows } => {
                assert_eq!(header.len(), 2);
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0][0][0].plain(), "1");
            }
            other => panic!("table expected, got {other:?}"),
        }
    }
}
