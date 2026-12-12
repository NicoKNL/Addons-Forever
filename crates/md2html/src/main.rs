//! AF-PR3B (review round 2, item 7) + AF-PR3C (item 5 scope): the release
//! pipeline's Markdown -> HTML renderer. The owner's scope: EXACTLY the
//! README and the PRIVACY document render to HTML, and the payload ships
//! the HTML files INSTEAD of the markdown variants (the round-2 8-page
//! html/ tree is retired; CHANGELOG, HELP, the specs and KEYBOARD stay
//! markdown in the repo, not in the payload). Pages render in a DARK MODE
//! stylesheet (self-contained CSS, offline renderer).
//!
//! Deterministic and offline (the matrix legs have no doc-toolchain
//! guarantee, and the output must byte-stabilize for the CI assertion):
//! a CommonMark/GFM subset - headings, paragraphs, lists, fenced code,
//! inline code, emphasis, links, autolinks, tables, rules - escaped into a
//! self-contained HTML page (no network resources).
//!
//! AF-PR4 (item 2): the payload ships the executable + README.html +
//! PRIVACY.html and nothing else, so a link to a repo file that is NOT in
//! the zip (LICENSE, CHANGELOG.md, docs/*, screenshots, the repo-relative
//! releases path) must not render as an anchor. Relative links that point
//! AT one of the two shipped pages are rewritten to their .html target;
//! every other relative link is de-linked (the label text stays) and
//! images are dropped. `check` gates it: every href on a shipped page must
//! be external (http/https/mailto), an in-page anchor, or the HTML pair.
//!
//! CLI:
//!   md2html render <mapfile>   one `src.md<TAB>out.html` pair per line
//!   md2html check  <mapfile>   the map is exactly README + PRIVACY (the
//!                              scope gate), every out exists, its
//!                              <h1..h6> sequence matches the source's ATX
//!                              headings exactly, it carries the dark
//!                              CSS, and it links only payload-safe
//!                              targets

use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let (Some(mode), Some(map)) = (args.get(1), args.get(2)) else {
        eprintln!("usage: md2html <render|check> <mapfile>");
        return ExitCode::from(2);
    };
    let pairs = match read_map(map) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("md2html: {e}");
            return ExitCode::from(1);
        }
    };
    let mut failed = false;
    // AF-PR3C (item 5): the SCOPE gate. The owner's round-2 note was the
    // scope ("with the render to html I meant only the readme and privacy
    // docs") - `check` fails if the map renders anything else, so the
    // 8-page tree can never come back.
    let scope_ok = pairs.len() == 2
        && pairs.iter().all(|(src, out)| {
            (src == "README.md" || src == "PRIVACY.md")
                && (out.ends_with("README.html") || out.ends_with("PRIVACY.html"))
        });
    if mode == "check" && !scope_ok {
        eprintln!(
            "md2html check: the map must render EXACTLY README.md and PRIVACY.md, \
             got {pairs:?}"
        );
        return ExitCode::from(1);
    }
    for (src, out) in pairs {
        let md = match std::fs::read_to_string(&src) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("md2html: {src}: {e}");
                failed = true;
                continue;
            }
        };
        let html = render_page(&src_title(&src), &md);
        match mode.as_str() {
            "render" => {
                if let Some(dir) = std::path::Path::new(&out).parent() {
                    if let Err(e) = std::fs::create_dir_all(dir) {
                        eprintln!("md2html: {out}: {e}");
                        failed = true;
                        continue;
                    }
                }
                let mut f = match std::fs::File::create(&out) {
                    Ok(f) => f,
                    Err(e) => {
                        eprintln!("md2html: {out}: {e}");
                        failed = true;
                        continue;
                    }
                };
                if let Err(e) = f.write_all(html.as_bytes()) {
                    eprintln!("md2html: {out}: {e}");
                    failed = true;
                }
                println!("md2html: {src} -> {out}");
            }
            "check" => {
                let on_disk = match std::fs::read_to_string(&out) {
                    Ok(t) => t,
                    Err(e) => {
                        eprintln!("md2html check: {out}: {e}");
                        failed = true;
                        continue;
                    }
                };
                let want = headings(&md);
                let got = html_headings(&on_disk);
                if want != got {
                    eprintln!(
                        "md2html check: {out} heading drift:\n  md:   {want:?}\n  html: {got:?}"
                    );
                    failed = true;
                } else {
                    println!(
                        "md2html check: {out} headings match {src} ({} of them)",
                        want.len()
                    );
                }
                // AF-PR3C (item 5): every shipped page carries the dark CSS
                for marker in DARK_CSS_MARKERS {
                    if !on_disk.contains(marker) {
                        eprintln!("md2html check: {out} is missing the dark CSS marker {marker:?}");
                        failed = true;
                    }
                }
                // AF-PR4 (item 2): every link on a shipped page points at
                // something the recipient can actually open (the zip ships
                // only the executable + this HTML pair)
                let bad = payload_link_violations(&on_disk);
                if !bad.is_empty() {
                    eprintln!(
                        "md2html check: {out} links to files that are not in the payload: \
                         {bad:?}"
                    );
                    failed = true;
                } else {
                    println!("md2html check: {out} links are payload-safe");
                }
            }
            m => {
                eprintln!("md2html: unknown mode {m}");
                return ExitCode::from(2);
            }
        }
    }
    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn read_map(path: &str) -> Result<Vec<(String, String)>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let mut pairs = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (src, out) = line
            .split_once('\t')
            .ok_or_else(|| format!("{path}: tab-separated pair expected, got {line:?}"))?;
        pairs.push((src.trim().to_string(), out.trim().to_string()));
    }
    Ok(pairs)
}

fn src_title(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

/// The ATX headings of a markdown document, in order (level + text).
pub fn headings(md: &str) -> Vec<(u8, String)> {
    let mut out = Vec::new();
    let mut fence = false;
    for line in md.lines() {
        let t = line.trim_start();
        if t.starts_with("```") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        if let Some(rest) = t.strip_prefix('#') {
            let hashes = rest.len() - rest.trim_start_matches('#').len() + 1;
            if (1..=6).contains(&hashes) {
                let text = rest.trim_start_matches('#').trim();
                if !text.is_empty() {
                    // inline-code spans in a heading are markers in the
                    // source; the HTML text node is the content (the
                    // check compares content)
                    out.push((hashes as u8, text.replace('`', "")));
                }
            }
        }
    }
    out
}

/// The headings present in a rendered HTML page, in order. Text nodes
/// only (a heading's inline code/links are stripped to their text).
pub fn html_headings(html: &str) -> Vec<(u8, String)> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(open) = find_heading_open(rest) {
        let level = rest.as_bytes()[open + 2] - b'0';
        let after = &rest[open + 3..];
        let Some(gt) = after.find('>') else { break };
        let after = &after[gt + 1..];
        let close_tag = format!("</h{level}>");
        let Some(close) = after.find(&close_tag) else {
            break;
        };
        out.push((level, unescape_entities(&strip_tags(&after[..close]))));
        rest = &after[close + close_tag.len()..];
    }
    out
}

/// The byte offset of the next `<hN>` opening tag (N in 1..=6).
fn find_heading_open(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i + 3 < bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1] == b'h'
            && (b'1'..=b'6').contains(&bytes[i + 2])
            && bytes[i + 3] == b'>'
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn unescape_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

/// Render a complete, self-contained HTML page for a markdown document.
pub fn render_page(title: &str, md: &str) -> String {
    let mut out = String::new();
    out.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    out.push_str(&format!("<title>{}</title>\n", escape(title)));
    out.push_str(STYLE);
    out.push_str("</head>\n<body>\n<main>\n");
    body(md, &mut out);
    out.push_str("</main>\n</body>\n</html>\n");
    out
}

/// AF-PR3C (item 5): the DARK MODE stylesheet (the owner's round-3 ask:
/// "render them in dark mode"). Dark background, light text, readable
/// code/quote/table tokens; self-contained (no network fonts, no external
/// CSS - the renderer is offline and the payload stands alone).
const STYLE: &str = "<style>\
:root{color-scheme:dark}\
body{font:16px/1.6 system-ui,sans-serif;margin:0;background:#14161a;color:#e6e8eb}\
main{max-width:46rem;margin:0 auto;padding:2rem 1.25rem 4rem}\
h1,h2,h3,h4{line-height:1.25;margin:1.6em 0 .5em;color:#f2f4f7}\
h1{font-size:1.9rem;border-bottom:1px solid #2c313a;padding-bottom:.3em}\
h2{font-size:1.45rem}\
h3{font-size:1.15rem}\
code{font:14px/1.5 ui-monospace,Menlo,Consolas,monospace;background:#22262e;padding:.1em .3em;border-radius:3px;color:#e6e8eb}\
pre{background:#1d2128;padding:.8rem 1rem;border-radius:6px;overflow:auto;border:1px solid #2c313a}\
pre code{background:none;padding:0}\
a{color:#7ab8ff}\
a:visited{color:#b48ce8}\
table{border-collapse:collapse;margin:1em 0}\
th,td{border:1px solid #2c313a;padding:.35em .7em;text-align:left}\
th{background:#1d2128;color:#f2f4f7}\
blockquote{margin:1em 0;padding-left:1em;border-left:3px solid #3a4150;color:#b8bec8}\
hr{border:none;border-top:1px solid #2c313a;margin:2em 0}\
img{max-width:100%;height:auto}\
</style>\n";

/// The dark-mode contract, asserted by `check` (AF-PR3C item 5 gate):
/// every rendered page carries the dark stylesheet.
const DARK_CSS_MARKERS: [&str; 3] = ["color-scheme:dark", "background:#14161a", "color:#e6e8eb"];

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn body(md: &str, out: &mut String) {
    let lines: Vec<&str> = md.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let raw = lines[i];
        let t = raw.trim();
        if t.is_empty() {
            i += 1;
            continue;
        }
        if t.starts_with("```") {
            let mut code = String::new();
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with("```") {
                code.push_str(lines[i]);
                code.push('\n');
                i += 1;
            }
            i += 1; // the closing fence
            out.push_str("<pre><code>");
            out.push_str(&escape(&code));
            out.push_str("</code></pre>\n");
            continue;
        }
        if t.starts_with('|') && i + 1 < lines.len() && is_table_sep(lines[i + 1].trim()) {
            let rows = collect_table(&lines, &mut i);
            out.push_str("<table>\n");
            for (r, row) in rows.iter().enumerate() {
                if r == 0 {
                    out.push_str("<thead><tr>");
                } else if r == 1 {
                    out.push_str("<tbody><tr>");
                } else {
                    out.push_str("<tr>");
                }
                for cell in row {
                    let tag = if r == 0 { "th" } else { "td" };
                    out.push_str(&format!("<{tag}>"));
                    inline(cell.trim(), out);
                    out.push_str(&format!("</{tag}>"));
                }
                out.push_str(if r == 0 { "</tr></thead>\n" } else { "</tr>\n" });
            }
            out.push_str("</table>\n");
            continue;
        }
        if let Some(rest) = t.strip_prefix("---").filter(|r| r.trim().is_empty()) {
            let _ = rest;
            out.push_str("<hr>\n");
            i += 1;
            continue;
        }
        if let Some((level, text)) = atx(t) {
            out.push_str(&format!("<h{level}>"));
            inline(text, out);
            out.push_str(&format!("</h{level}>\n"));
            i += 1;
            continue;
        }
        if t.starts_with("- ") || t.starts_with("* ") {
            out.push_str("<ul>\n");
            while i < lines.len() {
                let lt = lines[i].trim_start();
                if !(lt.starts_with("- ") || lt.starts_with("* ")) {
                    break;
                }
                out.push_str("<li>");
                inline(lt[2..].trim(), out);
                out.push_str("</li>\n");
                i += 1;
            }
            out.push_str("</ul>\n");
            continue;
        }
        if t.chars().next().is_some_and(|c| c.is_ascii_digit()) && t.contains(". ") {
            let first_dot = t.find(". ").unwrap();
            if t[..first_dot].chars().all(|c| c.is_ascii_digit()) {
                out.push_str("<ol>\n");
                while i < lines.len() {
                    let lt = lines[i].trim_start();
                    let Some(dot) = lt.find(". ") else { break };
                    if !lt[..dot].chars().all(|c| c.is_ascii_digit()) || lt[..dot].is_empty() {
                        break;
                    }
                    out.push_str("<li>");
                    inline(lt[dot + 2..].trim(), out);
                    out.push_str("</li>\n");
                    i += 1;
                }
                out.push_str("</ol>\n");
                continue;
            }
        }
        // paragraph: join consecutive prose lines
        let mut para = String::new();
        while i < lines.len() {
            let pt = lines[i].trim();
            if pt.is_empty()
                || pt.starts_with('#')
                || pt.starts_with('|')
                || pt.starts_with("```")
                || pt.starts_with("- ")
                || pt.starts_with("* ")
                || pt == "---"
            {
                break;
            }
            if !para.is_empty() {
                para.push(' ');
            }
            para.push_str(pt);
            i += 1;
        }
        out.push_str("<p>");
        inline(&para, out);
        out.push_str("</p>\n");
    }
}

fn is_table_sep(line: &str) -> bool {
    line.starts_with('|')
        && line.contains('-')
        && line
            .trim_matches('|')
            .split('|')
            .all(|c| !c.trim().is_empty() && c.trim().chars().all(|k| matches!(k, '-' | ':' | ' ')))
}

fn collect_table<'a>(lines: &[&'a str], i: &mut usize) -> Vec<Vec<&'a str>> {
    let mut rows: Vec<Vec<&str>> = Vec::new();
    while *i < lines.len() {
        let t = lines[*i].trim();
        if !t.starts_with('|') {
            break;
        }
        let cells: Vec<&str> = t.trim_matches('|').split('|').collect();
        if cells.iter().all(|c| {
            let c = c.trim();
            !c.is_empty() && c.chars().all(|k| matches!(k, '-' | ':' | ' '))
        }) {
            *i += 1; // header separator: structural, not a row
            continue;
        }
        rows.push(cells);
        *i += 1;
    }
    rows
}

fn atx(t: &str) -> Option<(u8, &str)> {
    let hashes = t.len() - t.trim_start_matches('#').len();
    if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
        let text = t[hashes..].trim();
        if !text.is_empty() {
            return Some((hashes as u8, text));
        }
    }
    None
}

/// AF-PR4 (item 2): what the renderer does with a link target, given the
/// release payload (executable + README.html + PRIVACY.html, nothing else).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    /// render the anchor with this href
    Keep(String),
    /// the target is a file that is not in the payload: no anchor
    Strip,
}

/// Classify a link URL: absolute web links and in-page anchors stay;
/// relative links to the two shipped pages are retargeted to their .html
/// name; every other relative target (LICENSE, CHANGELOG.md, docs/*,
/// screenshots, the repo-relative releases path) is de-linked.
pub fn classify_link(url: &str) -> LinkTarget {
    if url.starts_with("http://")
        || url.starts_with("https://")
        || url.starts_with("mailto:")
        || url.starts_with('#')
    {
        return LinkTarget::Keep(url.to_string());
    }
    let (path, frag) = match url.split_once('#') {
        Some((p, f)) => (p, Some(f)),
        None => (url, None),
    };
    let base = path.rsplit('/').next().unwrap_or(path);
    let shipped = match base {
        "README.md" => "README.html",
        "PRIVACY.md" => "PRIVACY.html",
        _ => return LinkTarget::Strip,
    };
    LinkTarget::Keep(match frag {
        Some(f) => format!("{shipped}#{f}"),
        None => shipped.to_string(),
    })
}

/// The payload-safety gate for `check`: every href on a rendered page must
/// be an absolute link, an in-page anchor, or one of the two shipped HTML
/// pages (optionally with an in-page anchor).
pub fn payload_link_violations(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(at) = rest.find("href=\"") {
        let after = &rest[at + "href=\"".len()..];
        let Some(end) = after.find('"') else { break };
        let href = &after[..end];
        let ok = href.starts_with("http://")
            || href.starts_with("https://")
            || href.starts_with("mailto:")
            || href.starts_with('#')
            || href == "README.html"
            || href == "PRIVACY.html"
            || href.starts_with("README.html#")
            || href.starts_with("PRIVACY.html#");
        if !ok {
            out.push(href.to_string());
        }
        rest = &after[end..];
    }
    out
}

/// Parse a `[label](url)` link at `i` (chars[i] == '['): label, url and the
/// index just past the closing ')'.
fn parse_link(chars: &[char], i: usize) -> Option<(String, String, usize)> {
    let close = (i + 1..chars.len()).find(|&j| chars[j] == ']')?;
    let after = close + 1;
    if chars.get(after) != Some(&'(') {
        return None;
    }
    let paren = (after..chars.len()).find(|&j| chars[j] == ')')?;
    let label: String = chars[i + 1..close].iter().collect();
    let url: String = chars[after + 1..paren].iter().collect();
    Some((label, url, paren + 1))
}

/// Inline markdown: code spans, autolinks, links, emphasis.
pub fn inline(s: &str, out: &mut String) {
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut text = String::new();
    let flush = |out: &mut String, text: &mut String| {
        if !text.is_empty() {
            out.push_str(&escape(text));
            text.clear();
        }
    };
    while i < chars.len() {
        match chars[i] {
            '`' => {
                if let Some(rel) = (i + 1..chars.len()).position(|j| chars[j] == '`') {
                    flush(out, &mut text);
                    out.push_str("<code>");
                    let code: String = chars[i + 1..i + 1 + rel].iter().collect();
                    out.push_str(&escape(&code));
                    out.push_str("</code>");
                    i += rel + 2;
                } else {
                    text.push('`');
                    i += 1;
                }
            }
            '<' => {
                if let Some(rel) = (i..chars.len()).position(|j| chars[j] == '>') {
                    let url: String = chars[i + 1..i + rel].iter().collect();
                    if url.starts_with("http://") || url.starts_with("https://") {
                        flush(out, &mut text);
                        out.push_str(&format!(
                            "<a href=\"{}\">{}</a>",
                            escape(&url),
                            escape(&url)
                        ));
                        i += rel + 1;
                        continue;
                    }
                }
                text.push('<');
                i += 1;
            }
            '!' => {
                // AF-PR4 (item 2): image syntax. No image asset ships in the
                // payload and the renderer is offline - drop the whole span
                // (a broken image link is exactly the complaint).
                if chars.get(i + 1) == Some(&'[') {
                    if let Some((_, _, next)) = parse_link(&chars, i + 1) {
                        i = next;
                        continue;
                    }
                }
                text.push('!');
                i += 1;
            }
            '[' => {
                if let Some((label, url, next)) = parse_link(&chars, i) {
                    flush(out, &mut text);
                    let mut label_html = String::new();
                    inline(&label, &mut label_html);
                    match classify_link(&url) {
                        LinkTarget::Keep(href) => {
                            out.push_str(&format!(
                                "<a href=\"{}\">{}</a>",
                                escape(&href),
                                label_html
                            ));
                        }
                        // AF-PR4 (item 2): the target file is not in the zip
                        // - keep the words, drop the link
                        LinkTarget::Strip => out.push_str(&label_html),
                    }
                    i = next;
                    continue;
                }
                text.push('[');
                i += 1;
            }
            '*' if i + 1 < chars.len() && chars[i + 1] == '*' => {
                if let Some(rel) = (i + 2..chars.len().saturating_sub(1))
                    .find(|k| chars[*k] == '*' && *k + 1 < chars.len() && chars[*k + 1] == '*')
                {
                    flush(out, &mut text);
                    let inner: String = chars[i + 2..rel].iter().collect();
                    out.push_str("<strong>");
                    inline(&inner, out);
                    out.push_str("</strong>");
                    i = rel + 2;
                } else {
                    text.push('*');
                    i += 1;
                }
            }
            '_' if word_boundary(&chars, i) => {
                if let Some(rel) = (i + 1..chars.len()).position(|j| {
                    chars[j] == '_' && {
                        let next = chars.get(j + 1).copied();
                        !next.is_some_and(|c| c.is_alphanumeric())
                    }
                }) {
                    flush(out, &mut text);
                    let inner: String = chars[i + 1..i + 1 + rel].iter().collect();
                    out.push_str("<em>");
                    inline(&inner, out);
                    out.push_str("</em>");
                    i += rel + 2;
                } else {
                    text.push('_');
                    i += 1;
                }
            }
            c => {
                text.push(c);
                i += 1;
            }
        }
    }
    flush(out, &mut text);
}

fn word_boundary(chars: &[char], i: usize) -> bool {
    i == 0 || !chars[i - 1].is_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_extract_in_order_respecting_fences() {
        let md = "# Title\n\nSome text\n\n## Sub\n```\n# not a heading\n```\n\n### Deep\n";
        assert_eq!(
            headings(md),
            vec![
                (1, "Title".to_string()),
                (2, "Sub".to_string()),
                (3, "Deep".to_string()),
            ]
        );
    }

    #[test]
    fn html_headings_round_trip_the_document() {
        let md = "# A\n\ntext\n\n## B & C\n\n## D <e>\n";
        let html = render_page("t", md);
        assert_eq!(
            html_headings(&html),
            vec![
                (1, "A".to_string()),
                (2, "B & C".to_string()),
                (2, "D <e>".to_string()),
            ]
        );
    }

    #[test]
    fn renders_structured_blocks() {
        let md = "- one\n- **two**\n\n1. first\n2. second\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n";
        let html = render_page("t", md);
        assert!(html.contains("<ul>\n<li>one</li>\n<li><strong>two</strong></li>\n</ul>"));
        assert!(html.contains("<ol>\n<li>first</li>\n<li>second</li>\n</ol>"));
        assert!(html.contains("<thead><tr><th>a</th><th>b</th></tr></thead>"));
        assert!(html.contains("<tbody><tr><td>1</td><td>2</td></tr>"));
    }

    #[test]
    fn inlines_links_code_and_escapes() {
        let md = "see <https://example.com> and [repo](https://x.y) and `a < b` & raw\n";
        let html = render_page("t", md);
        assert!(html.contains("<a href=\"https://example.com\">https://example.com</a>"));
        assert!(html.contains("<a href=\"https://x.y\">repo</a>"));
        assert!(html.contains("<code>a &lt; b</code>"));
        assert!(html.contains("&amp; raw"));
    }

    #[test]
    fn fenced_code_is_escaped_verbatim() {
        let md = "```\nif a < b && c > d { x &= y }\n```\n";
        let html = render_page("t", md);
        assert!(html
            .contains("<pre><code>if a &lt; b &amp;&amp; c &gt; d { x &amp;= y }\n</code></pre>"));
    }

    #[test]
    fn the_shipped_docs_round_trip_their_headings() {
        for name in [
            "README.md",
            "CHANGELOG.md",
            "PRIVACY.md",
            "docs/HELP.md",
            "docs/KEYBOARD.md",
        ] {
            let path = format!("{}/../../{name}", env!("CARGO_MANIFEST_DIR"));
            let Ok(md) = std::fs::read_to_string(&path) else {
                continue; // cross-target check builds: the docs ride the repo
            };
            let html = render_page(name, &md);
            assert_eq!(headings(&md), html_headings(&html), "{name} heading drift");
        }
    }

    #[test]
    fn rendering_is_deterministic() {
        let md =
            std::fs::read_to_string(format!("{}/../../docs/HELP.md", env!("CARGO_MANIFEST_DIR")))
                .unwrap_or_else(|_| "# Help\n\nhelp\n".to_string());
        assert_eq!(render_page("HELP.md", &md), render_page("HELP.md", &md));
    }

    /// AF-PR3C (item 5) gate: the shipped pages render in DARK MODE - dark
    /// background, light text, the readable code/quote tokens - self-contained
    /// (no network resources), asserted through the public marker contract.
    #[test]
    fn the_pages_ship_dark_mode_self_contained_css() {
        let html = render_page("README.md", "# Dark\n\ntext\n");
        for marker in DARK_CSS_MARKERS {
            assert!(html.contains(marker), "the dark CSS marker {marker:?}");
        }
        // readable code + quote tokens on the dark surface
        assert!(html.contains("background:#22262e"), "inline code surface");
        assert!(html.contains("border-left:3px solid #3a4150"), "quote rule");
        // self-contained: no network resources
        assert!(!html.contains("http:"), "no plain-http resources");
        assert!(
            !html.contains("<link"),
            "no external stylesheets (offline renderer)"
        );
        // the light-mode tokens are gone
        assert!(!html.contains("background:#fff"), "no light background");
    }

    /// AF-PR3C (item 5) gate: the map scope - EXACTLY README + PRIVACY
    /// (the owner: "with the render to html I meant only the readme and
    /// privacy docs"), HTML at the payload root (not an html/ tree).
    #[test]
    fn the_map_scopes_to_readme_and_privacy_html() {
        let path = format!("{}/../../docs/html-map.txt", env!("CARGO_MANIFEST_DIR"));
        let Ok(text) = std::fs::read_to_string(&path) else {
            return; // cross-target builds without the docs tree
        };
        let pairs: Vec<(String, String)> = text
            .lines()
            .map(|l| l.trim_end())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| {
                let (a, b) = l.split_once('\t').expect("tab pair");
                (a.trim().to_string(), b.trim().to_string())
            })
            .collect();
        assert_eq!(
            pairs,
            vec![
                (
                    "README.md".to_string(),
                    "dist/payload/README.html".to_string()
                ),
                (
                    "PRIVACY.md".to_string(),
                    "dist/payload/PRIVACY.html".to_string()
                ),
            ],
            "the map must render exactly the two shipped HTML pages"
        );
    }

    /// AF-PR4 (item 2) gate: links to files that are NOT in the release zip
    /// (LICENSE, CHANGELOG.md, docs/*, the repo-relative releases path) are
    /// removed - the label text stays, the anchor goes.
    #[test]
    fn links_to_files_that_are_not_in_the_payload_are_removed() {
        let md = "[LICENSE](LICENSE), [CHANGELOG.md](CHANGELOG.md), \
                  [docs/KEYBOARD.md](docs/KEYBOARD.md) and [Releases](../../releases)\n";
        let html = render_page("t", md);
        assert!(
            !html.contains("<a href"),
            "unshipped file links must not render as anchors: {html}"
        );
        for label in ["LICENSE", "CHANGELOG.md", "docs/KEYBOARD.md", "Releases"] {
            assert!(
                html.contains(label),
                "the label {label:?} must stay as text"
            );
        }
        assert_eq!(
            payload_link_violations(&html),
            Vec::<String>::new(),
            "the rendered page must pass the check gate"
        );
    }

    /// AF-PR4 (item 2) gate: the two shipped pages are kept as targets
    /// (retargeted to the .html name, anchor preserved); absolute web links
    /// and in-page anchors are untouched.
    #[test]
    fn shipped_and_external_links_survive() {
        let md = "[PRIVACY.md](PRIVACY.md), [README.md](README.md#features), \
                  [egui](https://github.com/emilk/egui), [top](#top)\n";
        let html = render_page("t", md);
        assert!(
            html.contains("<a href=\"PRIVACY.html\">PRIVACY.md</a>"),
            "{html}"
        );
        assert!(
            html.contains("<a href=\"README.html#features\">README.md</a>"),
            "{html}"
        );
        assert!(
            html.contains("<a href=\"https://github.com/emilk/egui\">egui</a>"),
            "{html}"
        );
        assert!(html.contains("<a href=\"#top\">top</a>"), "{html}");
        assert_eq!(payload_link_violations(&html), Vec::<String>::new());
    }

    /// AF-PR4 (item 2) gate: images point at assets the payload does not
    /// ship - the whole span is dropped (no <img>, no anchor, no label).
    #[test]
    fn images_are_dropped_whole() {
        let md = "![My Addons](docs/screenshots/addons.png) text\n";
        let html = render_page("t", md);
        assert!(!html.contains("<img"), "{html}");
        assert!(!html.contains("href"), "{html}");
        assert!(!html.contains("screenshots"), "{html}");
        assert!(!html.contains("!My Addons"), "{html}");
        assert!(html.contains("text"), "{html}");
    }

    #[test]
    fn classify_link_is_the_single_rule() {
        use LinkTarget::{Keep, Strip};
        assert_eq!(classify_link("https://x.y"), Keep("https://x.y".into()));
        assert_eq!(classify_link("http://x.y"), Keep("http://x.y".into()));
        assert_eq!(classify_link("mailto:a@b.c"), Keep("mailto:a@b.c".into()));
        assert_eq!(classify_link("#sec"), Keep("#sec".into()));
        assert_eq!(classify_link("PRIVACY.md"), Keep("PRIVACY.html".into()));
        assert_eq!(
            classify_link("dir/README.md#x"),
            Keep("README.html#x".into())
        );
        assert_eq!(classify_link("LICENSE"), Strip);
        assert_eq!(classify_link("CHANGELOG.md"), Strip);
        assert_eq!(classify_link("docs/KEYBOARD.md"), Strip);
        assert_eq!(classify_link("../../releases"), Strip);
        assert_eq!(classify_link("docs/screenshots/addons.png"), Strip);
        assert_eq!(classify_link(""), Strip);
    }

    #[test]
    fn check_flags_any_unshipped_href_in_the_rendered_page() {
        assert_eq!(
            payload_link_violations("<a href=\"LICENSE\">x</a><a href=\"CHANGELOG.md\">y</a>"),
            vec!["LICENSE".to_string(), "CHANGELOG.md".to_string()]
        );
        assert!(payload_link_violations(
            "<a href=\"https://x.y\">a</a> <a href=\"#b\">c</a> <a href=\"PRIVACY.html#d\">e</a>"
        )
        .is_empty());
    }

    /// AF-PR4 (item 2) gate on the REAL shipped document: the rendered
    /// README (the only shipped page with links) must contain zero anchors
    /// pointing at files the zip does not carry.
    #[test]
    fn the_shipped_readme_links_only_payload_safe_targets() {
        let path = format!("{}/../../README.md", env!("CARGO_MANIFEST_DIR"));
        let Ok(md) = std::fs::read_to_string(&path) else {
            return; // cross-target builds without the docs tree
        };
        let html = render_page("README.md", &md);
        assert_eq!(
            payload_link_violations(&html),
            Vec::<String>::new(),
            "the shipped README.html links to files that are not in the payload"
        );
        // the de-linked labels remain readable text (owner: remove the
        // LINKS, not the sentences)
        assert!(html.contains("CHANGELOG.md"), "the label text must survive");
        assert!(
            html.contains("PRIVACY.html"),
            "the privacy link is retargeted"
        );
    }
}
