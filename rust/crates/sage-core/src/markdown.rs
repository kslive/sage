//! Markdown → blocks / outline / plain text (`MarkdownService.swift`), line-based exactly like 1.1.0.
//! Blocks carry their inline text as Markdown **source** (after [`wrap_spaced_link_urls`]); the UI renders
//! it with `kit_ui::Text::markdown_inline` (the `AttributedString(markdown:, .inlineOnlyPreservingWhitespace)`
//! port). Block ids are stable across re-parses (1.1.0 gave every divider a fresh UUID → view churn).
//!
//! Swift string semantics kept: lines split on `\n` only (a `\r` stays in the line), trimming uses
//! `CharacterSet.whitespaces` (spaces/tabs, not newlines).

use std::collections::HashMap;

use crate::text::{is_swift_whitespace, trim_ws};

/// One rendered block (`MarkdownBlock`); `String` fields are inline Markdown source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownBlock {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph(String),
    CheckItem {
        checked: bool,
        text: String,
        source_line: usize,
    },
    Bullet {
        text: String,
        depth: usize,
    },
    Numbered {
        index: i64,
        text: String,
    },
    Quote(String),
    Callout {
        kind: String,
        text: String,
    },
    Code {
        language: Option<String>,
        code: String,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Divider,
}

/// Stable block identity for list diffing.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BlockId(pub String);

/// Outline entry (`OutlineItem`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heading {
    /// Ordinal among headings.
    pub id: usize,
    pub level: u8,
    pub text: String,
    /// 0-based source line.
    pub line: usize,
}

fn prefix12(s: &str) -> String {
    s.chars().take(12).collect()
}

impl MarkdownBlock {
    /// The 1.1.0 content-derived id (`MarkdownBlock.id`), divider excluded (see [`render_with_ids`]).
    pub fn base_id(&self) -> String {
        match self {
            MarkdownBlock::Heading { level, text } => {
                format!("h{level}-{}-{}", text.chars().count(), prefix12(text))
            }
            MarkdownBlock::Paragraph(text) => {
                format!("p-{}-{}", text.chars().count(), prefix12(text))
            }
            MarkdownBlock::CheckItem { source_line, .. } => format!("chk-{source_line}"),
            MarkdownBlock::Bullet { text, depth } => format!("ul-{depth}-{}", prefix12(text)),
            MarkdownBlock::Numbered { index, text } => format!("ol-{index}-{}", prefix12(text)),
            MarkdownBlock::Quote(text) => format!("q-{}", prefix12(text)),
            MarkdownBlock::Callout { kind, text } => format!("cal-{kind}-{}", prefix12(text)),
            MarkdownBlock::Code { language, code } => {
                format!(
                    "code-{}-{}",
                    language.as_deref().unwrap_or(""),
                    code.chars().count()
                )
            }
            MarkdownBlock::Table { headers, rows } => {
                format!("tbl-{}-{}", headers.len(), rows.len())
            }
            MarkdownBlock::Divider => "hr".to_owned(),
        }
    }
}

/// [`render`] with ids that are unique within the document and identical for the same text:
/// the 1.1.0 formula, dividers numbered by ordinal, repeated ids suffixed `#2`, `#3`, … in order.
/// Appending text (streaming answers) never changes the ids of earlier unchanged blocks.
pub fn render_with_ids(md: &str) -> Vec<(BlockId, MarkdownBlock)> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut dividers = 0usize;
    render(md)
        .into_iter()
        .map(|b| {
            let base = if b == MarkdownBlock::Divider {
                dividers += 1;
                format!("hr-{dividers}")
            } else {
                b.base_id()
            };
            let n = seen.entry(base.clone()).or_insert(0);
            *n += 1;
            let id = if *n == 1 { base } else { format!("{base}#{n}") };
            (BlockId(id), b)
        })
        .collect()
}

/// `render(_:)`.
pub fn render(md: &str) -> Vec<MarkdownBlock> {
    let lines: Vec<&str> = md.split('\n').collect();
    let mut blocks = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut index = 0;

    fn flush(paragraph: &mut Vec<&str>, blocks: &mut Vec<MarkdownBlock>) {
        if !paragraph.is_empty() {
            blocks.push(MarkdownBlock::Paragraph(inline(&paragraph.join(" "))));
            paragraph.clear();
        }
    }

    while index < lines.len() {
        let raw = lines[index];
        let line = trim_ws(raw);

        if let Some(lang) = line.strip_prefix("```") {
            flush(&mut paragraph, &mut blocks);
            let lang = trim_ws(lang);
            let mut code: Vec<&str> = Vec::new();
            index += 1;
            while index < lines.len() && !trim_ws(lines[index]).starts_with("```") {
                code.push(lines[index]);
                index += 1;
            }
            blocks.push(MarkdownBlock::Code {
                language: (!lang.is_empty()).then(|| lang.to_owned()),
                code: code.join("\n"),
            });
            index += 1;
            continue;
        }

        if line.is_empty() {
            flush(&mut paragraph, &mut blocks);
            index += 1;
            continue;
        }

        if line == "---" || line == "***" || line == "___" {
            flush(&mut paragraph, &mut blocks);
            blocks.push(MarkdownBlock::Divider);
            index += 1;
            continue;
        }

        if let Some(level) = heading_level(line) {
            flush(&mut paragraph, &mut blocks);
            blocks.push(MarkdownBlock::Heading {
                level,
                text: inline(trim_ws(&line[level as usize..])),
            });
            index += 1;
            continue;
        }

        if let Some(check) = parse_check(line, index) {
            flush(&mut paragraph, &mut blocks);
            blocks.push(check);
            index += 1;
            continue;
        }

        if line.starts_with("- ") || line.starts_with("* ") {
            flush(&mut paragraph, &mut blocks);
            let depth = raw.bytes().take_while(|b| *b == b' ').count() / 2;
            blocks.push(MarkdownBlock::Bullet {
                text: inline(&line[2..]),
                depth,
            });
            index += 1;
            continue;
        }

        if let Some(numbered) = parse_numbered(line) {
            flush(&mut paragraph, &mut blocks);
            blocks.push(numbered);
            index += 1;
            continue;
        }

        if line.starts_with('>') {
            flush(&mut paragraph, &mut blocks);
            let mut quote: Vec<&str> = Vec::new();
            while index < lines.len() && trim_ws(lines[index]).starts_with('>') {
                quote.push(trim_ws(&trim_ws(lines[index])[1..]));
                index += 1;
            }
            blocks.push(parse_quote_block(&quote));
            continue;
        }

        if line.contains('|') && index + 1 < lines.len() && is_separator_row(lines[index + 1]) {
            flush(&mut paragraph, &mut blocks);
            let (table, consumed) = parse_table(&lines, index);
            blocks.push(table);
            index += consumed;
            continue;
        }

        paragraph.push(line);
        index += 1;
    }
    flush(&mut paragraph, &mut blocks);
    blocks
}

/// `outline(_:)`: ATX headings (1–6 `#` + a space) with their 0-based line.
pub fn outline(md: &str) -> Vec<Heading> {
    let mut items = Vec::new();
    for (line_no, line) in md.split('\n').enumerate() {
        let trimmed = trim_ws(line);
        if let Some(level) = heading_level(trimmed) {
            let text = trim_ws(trimmed.trim_start_matches('#')).to_owned();
            items.push(Heading {
                id: items.len(),
                level,
                text,
                line: line_no,
            });
        }
    }
    items
}

/// `plainText(_:)`: Markdown markers → spaces (`#`, `>`, `` ` ``, `*`, `_`, then `- [ ]`, `- [x]`, `- `,
/// `|`, `---`, in that order), newlines → spaces, words re-joined by single spaces. Search/palette text.
pub fn plain_text(md: &str) -> String {
    // The five single-character markers commute, so one pass replaces them all.
    let s: String = md
        .chars()
        .map(|c| {
            if matches!(c, '#' | '>' | '`' | '*' | '_') {
                ' '
            } else {
                c
            }
        })
        .collect();
    // Order-dependent multi-character patterns, exactly as 1.1.0's sequential `replacingOccurrences`.
    let s = s
        .replace("- [ ]", " ")
        .replace("- [x]", " ")
        .replace("- ", " ");
    // `|` and `---` cannot create or destroy each other's matches; newlines last.
    let s = s.replace('|', " ").replace("---", " ");
    let mut out = String::with_capacity(s.len());
    for word in s
        .split(|c: char| c == '\n' || is_swift_whitespace(c))
        .filter(|w| !w.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Markdown links whose URL contains whitespace (`[t](Helpers/A B.md)`, invalid CommonMark — the whole
/// paragraph rendered raw in 1.1.0 before this fix) get the URL wrapped in `<…>`; URLs already in `<>`
/// or without whitespace are untouched. Same as the ICU regex `\]\(([^)<>\n]*\s[^)<>\n]*)\)` → `](<$1>)`.
pub fn wrap_spaced_link_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut rest = text;
    while let Some(pos) = rest.find("](") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 2..];
        let run_len = after.find([')', '<', '>', '\n']).unwrap_or(after.len());
        let run = &after[..run_len];
        let closes = after[run_len..].starts_with(')');
        if closes && run.chars().any(is_icu_space) {
            out.push_str("](<");
            out.push_str(run);
            out.push_str(">)");
            rest = &after[run_len + 1..];
        } else {
            // No match at this "](": emit "]" and rescan from "(" (regex semantics: next start position).
            out.push(']');
            rest = &rest[pos + 1..];
        }
    }
    out.push_str(rest);
    out
}

/// ICU `\s` = `[\t\n\f\r\p{Z}]`.
fn is_icu_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{0C}' | '\r' | '\u{2028}' | '\u{2029}')
        || is_swift_whitespace(c) && c != '\t'
}

fn inline(text: &str) -> String {
    wrap_spaced_link_urls(text)
}

fn heading_level(line: &str) -> Option<u8> {
    let hashes = line.bytes().take_while(|b| *b == b'#').count();
    if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
        Some(hashes as u8)
    } else {
        None
    }
}

fn parse_check(line: &str, source_line: usize) -> Option<MarkdownBlock> {
    let head: String = line.chars().take(6).flat_map(char::to_lowercase).collect();
    let checked = match head.as_str() {
        "- [ ] " => false,
        "- [x] " => true,
        _ => return None,
    };
    let text = line.char_indices().nth(6).map_or("", |(i, _)| &line[i..]);
    Some(MarkdownBlock::CheckItem {
        checked,
        text: inline(text),
        source_line,
    })
}

fn parse_numbered(line: &str) -> Option<MarkdownBlock> {
    let dot = line.find('.')?;
    let number: i64 = line[..dot].parse().ok()?;
    let after = &line[dot + 1..];
    if !after.starts_with(' ') {
        return None;
    }
    Some(MarkdownBlock::Numbered {
        index: number,
        text: inline(trim_ws(after)),
    })
}

fn parse_quote_block(lines: &[&str]) -> MarkdownBlock {
    if let Some(first) = lines.first()
        && let Some(after_bang) = first.strip_prefix("[!")
    {
        let kind: String = after_bang.chars().take_while(|c| *c != ']').collect();
        let first_clean = first.find(']').map_or("", |i| trim_ws(&first[i + 1..]));
        let mut rest: Vec<&str> = lines.to_vec();
        rest[0] = first_clean;
        let text = rest
            .into_iter()
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        return MarkdownBlock::Callout {
            kind,
            text: inline(&text),
        };
    }
    MarkdownBlock::Quote(inline(&lines.join(" ")))
}

fn is_separator_row(line: &str) -> bool {
    let t = trim_ws(line);
    t.contains('-') && t.contains('|') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn table_cells(line: &str) -> Vec<String> {
    trim_ws(line)
        .trim_matches('|')
        .split('|')
        .map(|c| inline(trim_ws(c)))
        .collect()
}

fn parse_table(lines: &[&str], start: usize) -> (MarkdownBlock, usize) {
    let headers = table_cells(lines[start]);
    let mut rows = Vec::new();
    let mut index = start + 2;
    while index < lines.len() && lines[index].contains('|') {
        rows.push(table_cells(lines[index]));
        index += 1;
    }
    (MarkdownBlock::Table { headers, rows }, index - start)
}

#[cfg(test)]
mod tests {
    //! Port of `MarkdownService/Tests/MarkdownServiceTests.swift` (23 tests; the AttributedString link-run
    //! check of `testSpacedLinkRendersAsLinkNotRawMarkdown` lives in sage-design on kit-ui's inline parser).
    use super::*;

    #[test]
    fn test_headings() {
        let levels: Vec<u8> = render("# H1\n## H2\n### H3")
            .into_iter()
            .filter_map(|b| {
                if let MarkdownBlock::Heading { level, .. } = b {
                    Some(level)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(levels, [1, 2, 3]);
    }

    #[test]
    fn test_paragraph() {
        assert_eq!(
            render("Just a paragraph."),
            [MarkdownBlock::Paragraph("Just a paragraph.".into())]
        );
    }

    #[test]
    fn test_wrap_spaced_link_urls() {
        assert_eq!(
            wrap_spaced_link_urls("[t](Helpers/A B.md)"),
            "[t](<Helpers/A B.md>)"
        );
        assert_eq!(wrap_spaced_link_urls("[A B](C D.md)"), "[A B](<C D.md>)");
        assert_eq!(wrap_spaced_link_urls("[t](<A B.md>)"), "[t](<A B.md>)");
        assert_eq!(wrap_spaced_link_urls("[t](nospace.md)"), "[t](nospace.md)");
    }

    #[test]
    fn test_spaced_link_renders_as_link_not_raw_markdown() {
        let blocks = render("В папке есть файл: [MeetRec Setup](Helpers/MeetRec Setup.md).");
        assert_eq!(
            blocks,
            [MarkdownBlock::Paragraph(
                "В папке есть файл: [MeetRec Setup](<Helpers/MeetRec Setup.md>).".into()
            )]
        );
    }

    #[test]
    fn test_check_items() {
        let checks: Vec<bool> = render("- [ ] todo\n- [x] done")
            .into_iter()
            .filter_map(|b| {
                if let MarkdownBlock::CheckItem { checked, .. } = b {
                    Some(checked)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(checks, [false, true]);
    }

    #[test]
    fn test_bullet_and_numbered() {
        assert!(
            render("- one\n- two")
                .iter()
                .any(|b| matches!(b, MarkdownBlock::Bullet { .. }))
        );
        assert!(
            render("1. first\n2. second")
                .iter()
                .any(|b| matches!(b, MarkdownBlock::Numbered { .. }))
        );
    }

    #[test]
    fn test_quote() {
        assert!(
            render("> quoted")
                .iter()
                .any(|b| matches!(b, MarkdownBlock::Quote(_)))
        );
    }

    #[test]
    fn test_code_block_with_language() {
        let blocks = render("```swift\nlet x = 1\n```");
        let Some(MarkdownBlock::Code { language, code }) = blocks
            .iter()
            .find(|b| matches!(b, MarkdownBlock::Code { .. }))
        else {
            panic!("expected code")
        };
        assert_eq!(language.as_deref(), Some("swift"));
        assert!(code.contains("let x = 1"));
    }

    #[test]
    fn test_code_block_keeps_markdown_chars() {
        assert!(
            !render("```\n# not a heading\n- not a bullet\n```")
                .iter()
                .any(|b| matches!(b, MarkdownBlock::Heading { .. }))
        );
    }

    #[test]
    fn test_table() {
        let blocks = render("| A | B |\n| --- | --- |\n| 1 | 2 |");
        let Some(MarkdownBlock::Table { headers, rows }) = blocks
            .iter()
            .find(|b| matches!(b, MarkdownBlock::Table { .. }))
        else {
            panic!("expected table")
        };
        assert_eq!(headers.len(), 2);
        assert_eq!(rows[0].len(), 2);
    }

    #[test]
    fn test_divider() {
        assert!(render("---").contains(&MarkdownBlock::Divider));
    }

    #[test]
    fn test_empty_input() {
        assert!(render("").is_empty());
    }

    #[test]
    fn test_outline_extracts_headings_only() {
        let items = outline("# Title\nbody text\n## Section\nmore");
        assert_eq!(items.len(), 2);
        assert_eq!(
            (items[0].level, items[0].text.as_str(), items[0].line),
            (1, "Title", 0)
        );
        assert_eq!(
            (items[1].level, items[1].text.as_str(), items[1].line),
            (2, "Section", 2)
        );
    }

    #[test]
    fn test_plain_text_strips_syntax() {
        let p = plain_text("# Title\n- **bold** item\n> quote");
        assert!(!p.contains('#') && !p.contains('>'));
        assert!(p.to_lowercase().contains("title"));
        assert_eq!(p, "Title bold item quote");
    }

    #[test]
    fn test_plain_text_empty() {
        assert_eq!(plain_text(""), "");
    }

    #[test]
    fn test_callout_kind() {
        assert_eq!(
            render("> [!warning] Будь осторожен").first(),
            Some(&MarkdownBlock::Callout {
                kind: "warning".into(),
                text: "Будь осторожен".into()
            })
        );
    }

    #[test]
    fn test_check_item_source_line() {
        let blocks = render("intro\n- [ ] task");
        assert!(blocks.contains(&MarkdownBlock::CheckItem {
            checked: false,
            text: "task".into(),
            source_line: 1
        }));
    }

    #[test]
    fn test_bullet_depth_nested() {
        let depths: Vec<usize> = render("- top\n  - nested")
            .into_iter()
            .filter_map(|b| {
                if let MarkdownBlock::Bullet { depth, .. } = b {
                    Some(depth)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(depths, [0, 1]);
    }

    #[test]
    fn test_numbered_keeps_index() {
        assert_eq!(
            render("3. третий").first(),
            Some(&MarkdownBlock::Numbered {
                index: 3,
                text: "третий".into()
            })
        );
    }

    #[test]
    fn test_heading_levels_456() {
        let levels: Vec<u8> = render("#### H4\n##### H5\n###### H6")
            .into_iter()
            .filter_map(|b| {
                if let MarkdownBlock::Heading { level, .. } = b {
                    Some(level)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(levels, [4, 5, 6]);
    }

    #[test]
    fn test_divider_variants() {
        assert!(render("***").contains(&MarkdownBlock::Divider));
        assert!(render("___").contains(&MarkdownBlock::Divider));
    }

    #[test]
    fn test_table_values() {
        let blocks = render("| A | B |\n| --- | --- |\n| 1 | 2 |");
        assert_eq!(
            blocks,
            [MarkdownBlock::Table {
                headers: vec!["A".into(), "B".into()],
                rows: vec![vec!["1".into(), "2".into()]]
            }]
        );
    }

    #[test]
    fn test_frontmatter_renders_as_dividers_and_paragraph() {
        let blocks = render("---\ntitle: T\n---\nbody");
        assert_eq!(
            blocks
                .iter()
                .filter(|b| **b == MarkdownBlock::Divider)
                .count(),
            2
        );
        assert!(
            blocks
                .iter()
                .any(|b| matches!(b, MarkdownBlock::Paragraph(t) if t.contains("title")))
        );
    }

    // ── 2.0 additions ────────────────────────────────────────────────────────────────────────────

    #[test]
    fn block_ids_stable_and_unique() {
        let md = "# T\n\n---\npara\n\n---\npara\n\n- [ ] a\n- [ ] b\n```\ncode\n```";
        let a = render_with_ids(md);
        let b = render_with_ids(md);
        assert_eq!(a, b, "same text → same ids");
        let ids: std::collections::HashSet<_> = a.iter().map(|(id, _)| id.clone()).collect();
        assert_eq!(ids.len(), a.len(), "ids unique: {a:?}");
        assert_eq!(a[1].0, BlockId("hr-1".into()));
        assert_eq!(a[3].0, BlockId("hr-2".into()));
        assert_eq!(a[4].0, BlockId(format!("{}#2", a[2].0.0)));
        // Streaming: appending keeps earlier ids.
        let longer = render_with_ids(&format!("{md}\n\nmore text"));
        assert_eq!(&longer[..a.len()], &a[..]);
    }

    #[test]
    fn swift_quirks_kept() {
        // `\r` is not trimmed (CharacterSet.whitespaces), `+3.` parses like Swift `Int("+3")`.
        assert_eq!(
            render("# A\r"),
            [MarkdownBlock::Heading {
                level: 1,
                text: "A\r".into()
            }]
        );
        assert_eq!(
            render("+3. x"),
            [MarkdownBlock::Numbered {
                index: 3,
                text: "x".into()
            }]
        );
        assert_eq!(
            render("#no space"),
            [MarkdownBlock::Paragraph("#no space".into())]
        );
        assert_eq!(
            render("- [X] Done"),
            [MarkdownBlock::CheckItem {
                checked: true,
                text: "Done".into(),
                source_line: 0
            }]
        );
        // Unclosed fence swallows the rest.
        assert_eq!(
            render("```\na"),
            [MarkdownBlock::Code {
                language: None,
                code: "a".into()
            }]
        );
        // Quote lines continue while trimmed lines start with '>'.
        assert_eq!(
            render("> a\n  > b\nc"),
            [
                MarkdownBlock::Quote("a b".into()),
                MarkdownBlock::Paragraph("c".into())
            ]
        );
        // Sequential plain-text replacement: "-|" keeps the dash ("- " pass runs before "|").
        assert_eq!(plain_text("-|x"), "- x");
        assert_eq!(plain_text("a\r\nb"), "a\r b");
    }

    #[test]
    fn wrap_rescans_after_non_match() {
        assert_eq!(wrap_spaced_link_urls("[a](b)[c](d e)"), "[a](b)[c](<d e>)");
        assert_eq!(wrap_spaced_link_urls("[a](b <x> y)"), "[a](b <x> y)");
        assert_eq!(wrap_spaced_link_urls("](\u{A0})"), "](<\u{A0}>)");
    }
}
