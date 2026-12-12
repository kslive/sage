//! Markdown links `[text](target)` and wikilinks `[[Name]]`, `[[Name|alias]]`, `[[Name#heading]]`
//! (outside fenced/inline code), plus inline `#tags`.

use std::ops::Range;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    Markdown,
    Wiki,
}

/// One link occurrence in a note's source text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawLink {
    pub kind: LinkKind,
    /// Decoded target without `#fragment` (markdown: percent-decoded, `<…>` stripped; wiki: the name).
    pub target: String,
    /// Byte range of the target as written (markdown: inside the parentheses without fragment/title;
    /// wiki: the name part before `|`/`#`).
    pub target_span: Range<usize>,
    /// Byte range of the whole link.
    pub span: Range<usize>,
    /// 1-based line number.
    pub line: u32,
}

/// Byte ranges of fenced code blocks and inline code spans (links/tags inside are ignored).
fn code_ranges(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut fence: Option<(usize, &str)> = None;
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        let t = line.trim_start();
        let marker = if t.starts_with("```") { Some("```") } else if t.starts_with("~~~") { Some("~~~") } else { None };
        match (fence, marker) {
            (None, Some(m)) => fence = Some((pos, m)),
            (Some((start, m)), Some(m2)) if m == m2 => {
                out.push(start..pos + line.len());
                fence = None;
            }
            (None, None) => {
                // Inline code spans on this line.
                let b = line.as_bytes();
                let mut i = 0;
                while i < b.len() {
                    if b[i] == b'`' {
                        let run = b[i..].iter().take_while(|c| **c == b'`').count();
                        let pat = &line[i..i + run];
                        if let Some(close) = line[i + run..].find(pat) {
                            out.push(pos + i..pos + i + run + close + run);
                            i += run + close + run;
                            continue;
                        }
                        i += run;
                        continue;
                    }
                    i += 1;
                }
            }
            _ => {}
        }
        pos += line.len();
    }
    if let Some((start, _)) = fence {
        out.push(start..text.len());
    }
    out
}

fn in_ranges(r: &[Range<usize>], i: usize) -> bool {
    r.iter().any(|x| x.contains(&i))
}

fn line_of(text: &str, i: usize) -> u32 {
    text[..i].bytes().filter(|b| *b == b'\n').count() as u32 + 1
}

/// Percent-decodes `%XX` sequences (invalid sequences are kept as written).
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

fn is_external(t: &str) -> bool {
    let lower = t.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("sage:")
        || lower.starts_with("file:")
        || lower.starts_with('#')
        || lower.contains("://")
}

/// Every internal link of `text` (external URLs and anchors-only links are skipped; image links
/// `![…](…)` are skipped).
pub fn parse_links(text: &str) -> Vec<RawLink> {
    let code = code_ranges(text);
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut next_code = 0; // `code` is sorted by start
    while i < b.len() {
        while next_code < code.len() && code[next_code].end <= i {
            next_code += 1;
        }
        if let Some(r) = code.get(next_code).filter(|r| r.start <= i) {
            i = r.end;
            continue;
        }
        if b[i] != b'[' {
            i += 1;
            continue;
        }
        // Wikilink.
        if b[i] == b'[' && i + 1 < b.len() && b[i + 1] == b'['
            && let Some(close) = text[i + 2..].find("]]") {
                let inner = &text[i + 2..i + 2 + close];
                if !inner.contains('\n') && !inner.is_empty() {
                    let name_end = inner.find(['|', '#']).unwrap_or(inner.len());
                    let name = inner[..name_end].trim();
                    if !name.is_empty() {
                        let lead = inner[..name_end].len() - inner[..name_end].trim_start().len();
                        let s = i + 2 + lead;
                        out.push(RawLink {
                            kind: LinkKind::Wiki,
                            target: name.to_string(),
                            target_span: s..s + name.len(),
                            span: i..i + 2 + close + 2,
                            line: line_of(text, i),
                        });
                    }
                    i += 2 + close + 2;
                    continue;
                }
            }
        // Markdown link [text](target "title"), not an image.
        if b[i] == b'[' && (i == 0 || b[i - 1] != b'!')
            && let Some(link) = markdown_link_at(text, i) {
                i = link.span.end;
                out.push(link);
                continue;
            }
        i += 1;
    }
    out
}

fn markdown_link_at(text: &str, i: usize) -> Option<RawLink> {
    let b = text.as_bytes();
    // Matching ']' on the same paragraph (nested brackets allowed one level).
    let mut depth = 0;
    let mut j = i;
    while j < b.len() && j - i < 2000 {
        match b[j] {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            b'\n' if j + 1 < b.len() && b[j + 1] == b'\n' => return None,
            _ => {}
        }
        j += 1;
    }
    if j + 1 >= b.len() || b[j] != b']' || b[j + 1] != b'(' {
        return None;
    }
    let open = j + 2;
    let (t_start, t_end, end) = if b.get(open) == Some(&b'<') {
        let close = text[open + 1..].find('>')? + open + 1;
        let paren = text[close..].find(')')? + close;
        (open + 1, close, paren + 1)
    } else {
        let mut k = open;
        let mut par = 0;
        while k < b.len() {
            match b[k] {
                b'(' => par += 1,
                b')' if par == 0 => break,
                b')' => par -= 1,
                b' ' | b'\n' | b'\t' => break,
                _ => {}
            }
            k += 1;
        }
        let paren = text[k..].find(')')? + k;
        if text[k..paren].contains('\n') {
            return None;
        }
        (open, k, paren + 1)
    };
    let raw = &text[t_start..t_end];
    if raw.is_empty() || is_external(raw) {
        return None;
    }
    let no_frag_len = raw.find('#').unwrap_or(raw.len());
    let target = percent_decode(&raw[..no_frag_len]);
    if target.is_empty() {
        return None;
    }
    Some(RawLink {
        kind: LinkKind::Markdown,
        target,
        target_span: t_start..t_start + no_frag_len,
        span: i..end,
        line: line_of(text, i),
    })
}

/// Inline `#tags` (letters, digits, `_`, `-`, `/`; not all digits; preceded by start/whitespace;
/// not in code, not a heading marker), lowercased.
pub fn inline_tags(text: &str) -> Vec<String> {
    inline_tag_spans(text).into_iter().map(|(r, _)| text[r.start + 1..r.end].to_lowercase()).collect()
}

/// Byte ranges (incl. `#`) and line numbers of inline tags.
pub fn inline_tag_spans(text: &str) -> Vec<(Range<usize>, u32)> {
    let code = code_ranges(text);
    let mut out = Vec::new();
    let body_start = super::frontmatter::parse(text).map(|f| f.range.end).unwrap_or(0);
    for (i, c) in text.char_indices() {
        if c != '#' || i < body_start || in_ranges(&code, i) {
            continue;
        }
        let prev = text[..i].chars().next_back();
        if prev.is_some_and(|p| !p.is_whitespace() && p != '(' && p != ',') {
            continue;
        }
        let rest = &text[i + 1..];
        let len: usize = rest
            .char_indices()
            .take_while(|(_, ch)| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/'))
            .last()
            .map(|(k, ch)| k + ch.len_utf8())
            .unwrap_or(0);
        if len == 0 {
            continue;
        }
        let tag = rest[..len].trim_end_matches(['/', '-']);
        if tag.is_empty() || tag.chars().all(|ch| ch.is_ascii_digit()) {
            continue;
        }
        out.push((i..i + 1 + tag.len(), line_of(text, i)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_markdown_and_wiki_links() {
        let t = "See [Plan](Work/Plan%20Q4.md#goals) and [[Meeting notes|notes]].\n\
                 ![img](assets/a.png) [web](https://x.y) `[[code]]`\n```\n[x](y.md)\n```\n[[Other#h]]";
        let l = parse_links(t);
        assert_eq!(l.len(), 3, "{l:?}");
        assert_eq!(l[0].kind, LinkKind::Markdown);
        assert_eq!(l[0].target, "Work/Plan Q4.md");
        assert_eq!(&t[l[0].target_span.clone()], "Work/Plan%20Q4.md");
        assert_eq!(l[1].target, "Meeting notes");
        assert_eq!(&t[l[1].target_span.clone()], "Meeting notes");
        assert_eq!(l[2].target, "Other");
        assert_eq!(l[2].line, 6);
    }

    #[test]
    fn angle_bracket_targets() {
        let t = "[a](<My Note.md>)";
        let l = parse_links(t);
        assert_eq!(l[0].target, "My Note.md");
        assert_eq!(&t[l[0].target_span.clone()], "My Note.md");
    }

    #[test]
    fn inline_tags_rules() {
        let t = "---\ntags: [fm]\n---\n# Heading\ntext #work and #планы/q4, not#this #123 `#code` (#paren)\n";
        assert_eq!(inline_tags(t), ["work", "планы/q4", "paren"]);
    }
}
