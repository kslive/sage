//! Chat answer Markdown (specs/06 §3.2–§3.3): the 1.1.0 `MarkdownBlock` set (heading, paragraph, check
//! item, bullet, numbered, quote, callout, code, table, divider — `sage_core::markdown::render` rules)
//! plus nested bullet/numbered/task lists, `~~strike~~`, autolinks, wikilinks `[[Note]]`, table column
//! alignment and «… ещё N строк» past 200 rows.
//!
//! **Incremental parse.** A streamed answer only ever grows, so [`ParsedDoc::update`] re-parses from the
//! block that may still change and keeps every earlier block (`Rc`) — and therefore its cached view —
//! untouched. Whether line `j` opens a block depends on lines `j` and `j + 1` (table delimiter look-ahead)
//! and on the list-indent stack before it, so after the old last line `k` grew, the first block that can
//! differ is the one containing line `k − 2`; each block records its start offset, line and parser state,
//! and the re-parse resumes from there. The result is identical to a full parse of the same text
//! (property-tested over every prefix of the fixtures), so a streamed answer renders exactly like the
//! final one. Block identity = ordinal index (stable while streaming).

use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use kit_ui::prelude::*;
use kit_ui::text::OBJECT_REPLACEMENT;
use sage_core::localization::{Key, plural};
use sage_core::markdown::{MarkdownBlock, wrap_spaced_link_urls};
use sage_design::markdown::markdown_block;
use sage_design::prelude::*;

use super::code::code_block_view;
use super::trace::{Glyph, glyph_attachment};

/// Tables render at most this many rows, then «… ещё N строк» (specs/06 §3.2).
pub const TABLE_MAX_ROWS: usize = 200;
/// Nesting cap for lists.
const MAX_DEPTH: u8 = 6;
/// Indent per list level (1.1.0 `MarkdownBlocksView` bullet indent).
pub const LIST_INDENT: f64 = 18.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ListMarker {
    Bullet,
    Ordered(u64),
    Task(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColumnAlign {
    Auto,
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TableData {
    pub headers: Vec<String>,
    pub aligns: Vec<ColumnAlign>,
    pub rows: Vec<Vec<String>>,
}

/// One block of a chat answer. `String`s are inline Markdown source.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ChatBlock {
    Heading { level: u8, text: String },
    Paragraph(String),
    Item { marker: ListMarker, depth: u8, text: String },
    Quote(String),
    Callout { kind: String, text: String },
    /// `closed = false` while the closing fence has not arrived (streaming) or never came.
    Code { lang: Option<String>, code: String, closed: bool },
    Table(TableData),
    Divider,
}

/// List indent stack (indent columns of the open list levels) — the only state carried between lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ListState(Vec<usize>);

impl ListState {
    fn depth_for(&mut self, indent: usize) -> u8 {
        while self.0.last().is_some_and(|&top| top > indent) {
            self.0.pop();
        }
        if self.0.last() != Some(&indent) {
            self.0.push(indent);
        }
        (self.0.len() - 1).min(MAX_DEPTH as usize) as u8
    }
}

#[derive(Clone, Debug)]
struct BlockStart {
    offset: usize,
    line: usize,
    state: ListState,
}

/// Parsed answer: blocks plus what the incremental re-parse needs.
#[derive(Clone, Debug, Default)]
pub struct ParsedDoc {
    pub blocks: Vec<Rc<ChatBlock>>,
    starts: Vec<BlockStart>,
    src_len: usize,
    /// Number of lines of the parsed source (`'\n'` count + 1).
    lines: usize,
    src_hash: u64,
}

fn hash_str(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

impl ParsedDoc {
    pub fn parse(src: &str) -> ParsedDoc {
        let mut d = ParsedDoc::default();
        d.update(src);
        d
    }

    /// Re-parses after `src` changed; returns the index of the first block that differs from before
    /// (`blocks.len()` when nothing changed). Append-only growth re-parses the tail only; anything
    /// else re-parses everything.
    pub fn update(&mut self, src: &str) -> usize {
        let grew = self.src_len > 0
            && src.len() >= self.src_len
            && src.is_char_boundary(self.src_len)
            && hash_str(&src[..self.src_len]) == self.src_hash;
        if grew && src.len() == self.src_len {
            return self.blocks.len();
        }
        let from = if grew {
            let target = self.lines.saturating_sub(1).saturating_sub(2);
            self.starts.iter().rposition(|s| s.line <= target).unwrap_or(0)
        } else {
            0
        };
        let (offset, line, state) = match self.starts.get(from) {
            Some(s) if grew => (s.offset, s.line, s.state.clone()),
            _ => (0, 0, ListState::default()),
        };
        let from = if grew && !self.starts.is_empty() { from } else { 0 };
        let fresh = parse_from(src, offset, line, state);
        let old: Vec<Rc<ChatBlock>> = self.blocks.drain(from..).collect();
        self.starts.truncate(from);
        let mut first_changed = None;
        for (i, (start, block)) in fresh.into_iter().enumerate() {
            let rc = match old.get(i) {
                Some(o) if **o == block => o.clone(),
                _ => {
                    first_changed.get_or_insert(from + i);
                    Rc::new(block)
                }
            };
            self.blocks.push(rc);
            self.starts.push(start);
        }
        if old.len() > self.blocks.len() - from {
            first_changed.get_or_insert(self.blocks.len());
        }
        self.src_len = src.len();
        self.src_hash = hash_str(src);
        self.lines = src.bytes().filter(|b| *b == b'\n').count() + 1;
        first_changed.unwrap_or(self.blocks.len())
    }
}

/// Convenience: blocks of `src` (full parse).
pub fn parse(src: &str) -> Vec<ChatBlock> {
    parse_from(src, 0, 0, ListState::default()).into_iter().map(|(_, b)| b).collect()
}

// ------------------------------------------------------------------------------------------- lines

struct Line<'a> {
    raw: &'a str,
    offset: usize,
}

/// Leading indent in columns (tab = 4) and the trimmed line (spaces/tabs, Swift `whitespaces`).
fn indent_and_trim(raw: &str) -> (usize, &str) {
    let mut cols = 0;
    for b in raw.bytes() {
        match b {
            b' ' => cols += 1,
            b'\t' => cols += 4,
            _ => break,
        }
    }
    (cols, raw.trim_matches(|c| c == ' ' || c == '\t'))
}

fn fence_open(t: &str) -> Option<(u8, usize, &str)> {
    let c = *t.as_bytes().first()?;
    if c != b'`' && c != b'~' {
        return None;
    }
    let n = t.bytes().take_while(|b| *b == c).count();
    if n < 3 {
        return None;
    }
    let info = t[n..].trim();
    if c == b'`' && info.contains('`') {
        return None;
    }
    Some((c, n, info))
}

fn is_fence_close(t: &str, c: u8, n: usize) -> bool {
    let m = t.bytes().take_while(|b| *b == c).count();
    m >= n && t[m..].trim().is_empty()
}

fn is_divider(t: &str) -> bool {
    let mut ch = None;
    let mut count = 0;
    for c in t.chars() {
        match c {
            ' ' | '\t' => {}
            '-' | '*' | '_' => {
                if ch.is_some_and(|x| x != c) {
                    return false;
                }
                ch = Some(c);
                count += 1;
            }
            _ => return false,
        }
    }
    count >= 3
}

fn heading(t: &str) -> Option<(u8, &str)> {
    let n = t.bytes().take_while(|b| *b == b'#').count();
    if (1..=6).contains(&n) && t.as_bytes().get(n) == Some(&b' ') {
        let text = t[n + 1..].trim();
        // Closing `###` sequence (CommonMark).
        let text = match text.trim_end_matches('#') {
            s if s.len() < text.len() && (s.is_empty() || s.ends_with(' ')) => s.trim_end(),
            _ => text,
        };
        Some((n as u8, text))
    } else {
        None
    }
}

/// List marker + the rest of the line (after the marker's space).
fn list_item(t: &str) -> Option<(ListMarker, &str)> {
    let (marker, rest) = if let Some(r) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("+ ")) {
        (ListMarker::Bullet, r)
    } else {
        let digits = t.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=9).contains(&digits) {
            return None;
        }
        let after = &t[digits..];
        let r = after.strip_prefix(". ").or_else(|| after.strip_prefix(") "))?;
        (ListMarker::Ordered(t[..digits].parse().ok()?), r)
    };
    let rest = rest.trim_start();
    for (pfx, checked) in [("[ ]", false), ("[x]", true), ("[X]", true)] {
        if let Some(r) = rest.strip_prefix(pfx)
            && (r.is_empty() || r.starts_with(' '))
        {
            let m = match marker {
                ListMarker::Bullet | ListMarker::Ordered(_) => ListMarker::Task(checked),
                m => m,
            };
            return Some((m, r.trim_start()));
        }
    }
    Some((marker, rest))
}

fn is_separator_row(t: &str) -> bool {
    t.contains('-') && t.contains('|') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

/// Cells of a table row: outer pipes dropped, `\|` and pipes inside code spans kept.
fn table_cells(t: &str) -> Vec<String> {
    let t = t.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = if t.ends_with('|') && !t.ends_with("\\|") { &t[..t.len() - 1] } else { t };
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut in_code = false;
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                cur.push('|');
                chars.next();
            }
            '`' => {
                in_code = !in_code;
                cur.push(c);
            }
            '|' if !in_code => cells.push(std::mem::take(&mut cur).trim().to_string()),
            _ => cur.push(c),
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

fn aligns(sep: &str, n: usize) -> Vec<ColumnAlign> {
    let mut v: Vec<ColumnAlign> = table_cells(sep)
        .iter()
        .map(|c| match (c.starts_with(':'), c.ends_with(':') && c.len() > 1) {
            (true, true) => ColumnAlign::Center,
            (true, false) => ColumnAlign::Left,
            (false, true) => ColumnAlign::Right,
            _ => ColumnAlign::Auto,
        })
        .collect();
    v.resize(n, ColumnAlign::Auto);
    v.truncate(n);
    v
}

/// Does trimmed line `t` (followed by `next`) open a block other than a paragraph?
fn opens_block(t: &str, next: Option<&str>) -> bool {
    fence_open(t).is_some()
        || is_divider(t)
        || heading(t).is_some()
        || list_item(t).is_some()
        || t.starts_with('>')
        || (t.contains('|') && next.is_some_and(|n| is_separator_row(indent_and_trim(n).1)))
}

fn callout_or_quote(lines: &[&str]) -> ChatBlock {
    if let Some(first) = lines.first()
        && let Some(after) = first.strip_prefix("[!")
        && let Some(close) = after.find(']')
    {
        let kind = after[..close].to_string();
        let mut rest: Vec<&str> = vec![after[close + 1..].trim()];
        rest.extend_from_slice(&lines[1..]);
        let text = rest.into_iter().filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
        return ChatBlock::Callout { kind, text };
    }
    ChatBlock::Quote(lines.join(" "))
}

/// Parses `src[offset..]` (starting at a line start, line number `line0`) with list state `state`.
fn parse_from(src: &str, offset: usize, line0: usize, mut state: ListState) -> Vec<(BlockStart, ChatBlock)> {
    let mut lines: Vec<Line> = Vec::new();
    let mut off = offset;
    for raw in src[offset..].split('\n') {
        lines.push(Line { raw, offset: off });
        off += raw.len() + 1;
    }
    let n = lines.len();
    let mut out: Vec<(BlockStart, ChatBlock)> = Vec::new();
    let mut i = 0;
    let next_raw = |i: usize| lines.get(i + 1).map(|l| l.raw);
    while i < n {
        let (indent, t) = indent_and_trim(lines[i].raw);
        if t.is_empty() {
            i += 1;
            continue;
        }
        let start = BlockStart { offset: lines[i].offset, line: line0 + i, state: state.clone() };

        if let Some((c, len, info)) = fence_open(t) {
            if indent == 0 {
                state.0.clear();
            }
            let mut code: Vec<&str> = Vec::new();
            let mut closed = false;
            i += 1;
            while i < n {
                let (_, ct) = indent_and_trim(lines[i].raw);
                if is_fence_close(ct, c, len) {
                    closed = true;
                    i += 1;
                    break;
                }
                // Drop the fence's own indentation from content lines.
                let raw = lines[i].raw;
                let strip = raw.bytes().take(indent).take_while(|b| *b == b' ').count();
                code.push(&raw[strip..]);
                i += 1;
            }
            let lang = info.split_whitespace().next().map(str::to_string);
            out.push((start, ChatBlock::Code { lang, code: code.join("\n"), closed }));
            continue;
        }
        if is_divider(t) {
            state.0.clear();
            out.push((start, ChatBlock::Divider));
            i += 1;
            continue;
        }
        if let Some((level, text)) = heading(t) {
            state.0.clear();
            out.push((start, ChatBlock::Heading { level, text: text.to_string() }));
            i += 1;
            continue;
        }
        if let Some((marker, text)) = list_item(t) {
            let depth = state.depth_for(indent);
            let mut text = text.to_string();
            i += 1;
            // Indented continuation lines belong to the item.
            while i < n {
                let (ci, ct) = indent_and_trim(lines[i].raw);
                if ct.is_empty() || ci == 0 || opens_block(ct, next_raw(i)) {
                    break;
                }
                text.push(' ');
                text.push_str(ct);
                i += 1;
            }
            out.push((start, ChatBlock::Item { marker, depth, text }));
            continue;
        }
        if t.starts_with('>') {
            if indent == 0 {
                state.0.clear();
            }
            let mut q: Vec<&str> = Vec::new();
            while i < n {
                let (_, qt) = indent_and_trim(lines[i].raw);
                let Some(rest) = qt.strip_prefix('>') else { break };
                q.push(rest.trim());
                i += 1;
            }
            out.push((start, callout_or_quote(&q)));
            continue;
        }
        if t.contains('|') && next_raw(i).is_some_and(|nx| is_separator_row(indent_and_trim(nx).1)) {
            state.0.clear();
            let headers = table_cells(t);
            let al = aligns(indent_and_trim(lines[i + 1].raw).1, headers.len());
            let mut rows = Vec::new();
            i += 2;
            while i < n {
                let (_, rt) = indent_and_trim(lines[i].raw);
                if rt.is_empty() || !rt.contains('|') {
                    break;
                }
                let mut cells = table_cells(rt);
                cells.resize(headers.len(), String::new());
                rows.push(cells);
                i += 1;
            }
            out.push((start, ChatBlock::Table(TableData { headers, aligns: al, rows })));
            continue;
        }
        // Paragraph: consecutive lines that open nothing else, joined by a space (1.1.0).
        if indent == 0 {
            state.0.clear();
        }
        let mut para = vec![t];
        i += 1;
        while i < n {
            let (_, pt) = indent_and_trim(lines[i].raw);
            if pt.is_empty() || opens_block(pt, next_raw(i)) {
                break;
            }
            para.push(pt);
            i += 1;
        }
        out.push((start, ChatBlock::Paragraph(para.join(" "))));
    }
    out
}

// ------------------------------------------------------------------------------------------ inline

/// Inline source → what `Text::markdown_inline` renders: spaced link URLs wrapped in `<…>` (1.1.0),
/// wikilinks `[[Note]]` / `[[Note|alias]]` → `[alias](<Note>)`, bare `http(s)://` URLs → `<url>`
/// autolinks (outside code spans and link brackets).
pub fn prep_inline(s: &str) -> String {
    let s = if s.contains("[[") { wikilinks(s) } else { s.to_string() };
    let s = if s.contains("://") { bare_urls(&s) } else { s };
    wrap_spaced_link_urls(&s)
}

fn wikilinks(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    let mut rest = s;
    while let Some(a) = rest.find("[[") {
        let Some(b) = rest[a + 2..].find("]]") else { break };
        let inner = &rest[a + 2..a + 2 + b];
        out.push_str(&rest[..a]);
        if inner.is_empty() || inner.contains('\n') {
            out.push_str(&rest[a..a + 4 + b]);
        } else {
            let (target, alias) = match inner.split_once('|') {
                Some((t, al)) => (t.trim(), al.trim()),
                None => {
                    let t = inner.trim();
                    let leaf = t.rsplit('/').next().unwrap_or(t);
                    (t, leaf.strip_suffix(".md").unwrap_or(leaf))
                }
            };
            out.push('[');
            out.push_str(alias);
            out.push_str("](<");
            out.push_str(target);
            out.push_str(">)");
        }
        rest = &rest[a + 4 + b..];
    }
    out.push_str(rest);
    out
}

fn bare_urls(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len() + 8);
    let (mut i, mut last) = (0, 0);
    let (mut in_code, mut brackets, mut in_dest) = (false, 0i32, false);
    while i < b.len() {
        match b[i] {
            b'`' => in_code = !in_code,
            b'[' if !in_code => brackets += 1,
            b']' if !in_code => {
                brackets = (brackets - 1).max(0);
                if b.get(i + 1) == Some(&b'(') {
                    in_dest = true;
                }
            }
            b')' if in_dest => in_dest = false,
            b'h' if !in_code && brackets == 0 && !in_dest => {
                let rest = &s[i..];
                let scheme = if rest.starts_with("https://") {
                    8
                } else if rest.starts_with("http://") {
                    7
                } else {
                    0
                };
                let prev = if i == 0 { b' ' } else { b[i - 1] };
                if scheme > 0 && !matches!(prev, b'<' | b'(' | b'/' | b'"') && !prev.is_ascii_alphanumeric() {
                    let mut end = rest.find(|c: char| c.is_whitespace() || c == '<' || c == '>').unwrap_or(rest.len());
                    while end > scheme && rest[..end].ends_with(['.', ',', ';', ':', '!', '?', ')', '»', '"', '\'']) {
                        end -= rest[..end].chars().next_back().map_or(1, char::len_utf8);
                    }
                    if end > scheme {
                        out.push_str(&s[last..i]);
                        out.push('<');
                        out.push_str(&rest[..end]);
                        out.push('>');
                        i += end;
                        last = i;
                        continue;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    out.push_str(&s[last..]);
    out
}

/// Where a link points (glyph + click routing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    External,
    Note,
    Folder,
}

/// `<…>` stripped (the inline parser keeps the angle brackets of a destination).
pub fn clean_href(href: &str) -> &str {
    let h = href.trim();
    h.strip_prefix('<').and_then(|x| x.strip_suffix('>')).unwrap_or(h)
}

pub fn link_kind(href: &str) -> LinkKind {
    let h = clean_href(href);
    let scheme = h.split_once(':').map(|(s, _)| s).filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)));
    match scheme {
        Some(_) => LinkKind::External,
        None if h.ends_with('/') => LinkKind::Folder,
        None => LinkKind::Note,
    }
}

/// Inline icon before note / folder links (mockup `.nlink svg`: the chat's file / folder glyph,
/// 12 pt, `vertical-align: -1px`, `margin-right: 2px`), drawn by kit-ui as a text attachment in the
/// link colour (pixel-checked by `chat_transcript::note_link_glyph_renders`).
pub const LINK_ICON_SIZE: f64 = 12.0;

fn link_icon(g: Glyph) -> Rc<TextAttachment> {
    thread_local! {
        static ICONS: RefCell<HashMap<Glyph, Rc<TextAttachment>>> = RefCell::new(HashMap::new());
    }
    ICONS.with(|m| m.borrow_mut().entry(g).or_insert_with(|| Rc::new(glyph_attachment(g, LINK_ICON_SIZE).baseline_offset(-1.0).spacing_after(2.0))).clone())
}

/// Inline Markdown → `Text`: note/folder links get their icon (part of the link, so it is clickable).
pub fn inline_text(s: &str) -> Text {
    with_link_icons(Text::markdown_inline(&prep_inline(s)))
}

pub(super) fn streaming_inline_text(s: &str) -> Text {
    with_link_icons(Text::markdown_streaming(&prep_inline(s)))
}

fn with_link_icons(text: Text) -> Text {
    let spans = text.spans;
    if !spans.iter().any(|sp| sp.link.is_some()) {
        return Text::spans(spans);
    }
    let mut out: Vec<TextSpan> = Vec::with_capacity(spans.len() + 2);
    let mut prev_link: Option<String> = None;
    for sp in spans {
        if let Some(l) = &sp.link
            && prev_link.as_ref() != Some(l)
        {
            let glyph = match link_kind(l) {
                LinkKind::Note => Some(Glyph::File),
                LinkKind::Folder => Some(Glyph::Folder),
                LinkKind::External => None,
            };
            if let Some(g) = glyph {
                out.push(TextSpan { text: OBJECT_REPLACEMENT.to_string(), attachment: Some(link_icon(g)), link: Some(l.clone()), ..Default::default() });
            }
        }
        prev_link = sp.link.clone();
        out.push(sp);
    }
    Text::spans(out)
}

// ------------------------------------------------------------------------------------------- views

/// What a block view needs besides the block.
#[derive(Clone, Copy, Debug)]
pub struct BlockCtx {
    pub is_first: bool,
    /// Width available to the answer column (tables size their columns from it).
    pub width: f64,
    /// Stable key of a streaming code block (incremental highlighting) — `None` when finished.
    pub stream_key: Option<u64>,
}

/// The block in Sage's chat style. 1.1.0 blocks render through `sage_design::markdown::markdown_block`
/// (visual parity); nesting, highlighting and the 2.0 table are added here.
pub fn block_view(p: &ThemePalette, block: &ChatBlock, cx: &BlockCtx) -> View {
    let inl = |s: &str| prep_inline(s);
    let v = match block {
        ChatBlock::Heading { level, text } => {
            // 1.1.0 heading (font, tracking, top padding) with 2.0 inline links/glyphs.
            inline_text(text)
                .font(sage_design::markdown::heading_font(*level))
                .tracking(if *level <= 2 { -0.4 } else { 0.0 })
                .foreground(p.tx)
                .padding_edges(Edges::TOP, if cx.is_first { 0.0 } else if *level <= 2 { 14.0 } else { 8.0 })
        }
        ChatBlock::Paragraph(text) => inline_text(text).sage_type(SageTextStyle::Ui).foreground(p.tx).line_spacing(4.0),
        ChatBlock::Item { marker, depth, text } => item_view(p, *marker, *depth, text),
        ChatBlock::Quote(text) => markdown_block(p, &MarkdownBlock::Quote(inl(text)), cx.is_first, None),
        ChatBlock::Callout { kind, text } => markdown_block(p, &MarkdownBlock::Callout { kind: kind.clone(), text: inl(text) }, cx.is_first, None),
        ChatBlock::Code { lang, code, .. } => code_block_view(p, lang.as_deref(), code, cx.stream_key),
        ChatBlock::Table(t) => table_view(p, t, cx.width),
        ChatBlock::Divider => markdown_block(p, &MarkdownBlock::Divider, cx.is_first, None),
    };
    v.text_selection(true)
}

fn item_view(p: &ThemePalette, marker: ListMarker, depth: u8, text: &str) -> View {
    let body = || inline_text(text).sage_type(SageTextStyle::Ui).line_spacing(4.0);
    let row = match marker {
        ListMarker::Bullet => HStack::new(views![
            Circle::new().fill(p.tx3).frame(FrameSpec::fixed(4.0, 4.0)).padding_edges(Edges::TOP, 7.0),
            body().foreground(p.tx),
        ])
        .alignment(VAlign::FirstTextBaseline)
        .spacing(9.0)
        .into_view(),
        ListMarker::Ordered(n) => HStack::new(views![
            Text::verbatim(format!("{n}.")).font(SageTextStyle::Ui.font().monospaced_digit()).foreground(p.tx3),
            body().foreground(p.tx),
        ])
        .alignment(VAlign::FirstTextBaseline)
        .spacing(9.0)
        .into_view(),
        ListMarker::Task(checked) => {
            // 1.1.0 `CheckItem` row (read-only in the chat: no toggle handler).
            markdown_block(p, &MarkdownBlock::CheckItem { checked, text: prep_inline(text), source_line: 0 }, false, None)
        }
    };
    row.padding_edges(Edges::LEADING, depth as f64 * LIST_INDENT)
}

/// Rough text width (General Sans 13: ~7 pt per char, wider for digits/capitals is close enough to
/// size table columns; the cells themselves are laid out by Core Text).
fn est_width(s: &str) -> f64 {
    s.chars().map(|c| if c.is_ascii_uppercase() || c.is_ascii_digit() { 7.6 } else if c.is_ascii() { 6.6 } else { 7.4 }).sum()
}

fn is_numeric_cell(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty()
        && s.chars().any(|c| c.is_ascii_digit())
        && s.chars().all(|c| c.is_ascii_digit() || " \u{a0}\u{202f},.-+−%₽$€".contains(c))
}

/// CSS `line-height` for `font` in kit-ui terms: (`.line_spacing` between lines, half-leading to add
/// above the first and below the last line). The mockup's line boxes are `font-size × factor`.
pub fn css_leading(font: &Font, line_height: f64) -> (f64, f64) {
    let (a, d) = kit_ui::metrics::line_box(font);
    let extra = (line_height - (a + d)).max(0.0);
    (extra, extra / 2.0)
}

/// Mockup `.md` line height (`line-height: 1.58`).
pub const MD_LINE_HEIGHT: f64 = 1.58;

/// The last row is a total row (mockup `tr.total`: tx, weight 500, `bgh` fill) when its first cell
/// reads «Итого» / «Всего» / «Total» (optionally bold).
pub fn is_total_row(t: &TableData, i: usize) -> bool {
    i + 1 == t.rows.len()
        && i > 0
        && t.rows[i].first().is_some_and(|c| {
            let w = c.trim().trim_matches('*').trim_matches('_').trim().to_lowercase();
            matches!(w.trim_end_matches(':'), "итого" | "всего" | "total" | "totals")
        })
}

/// Column widths for `avail`: content-sized (min 56, max 280), scaled up to fill when narrower; when
/// wider, the table keeps its widths and scrolls horizontally.
pub fn table_columns(t: &TableData, avail: f64) -> (Vec<f64>, bool) {
    let n = t.headers.len().max(1);
    let mut w: Vec<f64> = (0..n)
        .map(|c| {
            let mut m = t.headers.get(c).map_or(0.0, |h| est_width(h));
            for r in t.rows.iter().take(TABLE_MAX_ROWS) {
                m = m.max(r.get(c).map_or(0.0, |x| est_width(x)));
            }
            (m + 20.0).clamp(56.0, 280.0)
        })
        .collect();
    let total: f64 = w.iter().sum();
    if total < avail {
        let k = avail / total;
        w.iter_mut().for_each(|x| *x *= k);
        (w, false)
    } else {
        (w, total > avail + 0.5)
    }
}

fn table_view(p: &ThemePalette, t: &TableData, avail: f64) -> View {
    let avail = (avail - 2.0).max(120.0);
    let (widths, scrolls) = table_columns(t, avail);
    let numeric: Vec<bool> = (0..t.headers.len())
        .map(|c| {
            let mut any = false;
            let all = t.rows.iter().take(TABLE_MAX_ROWS).all(|r| {
                let cell = r.get(c).map_or("", |s| s.as_str());
                any |= !cell.trim().is_empty();
                cell.trim().is_empty() || is_numeric_cell(cell)
            });
            any && all
        })
        .collect();
    let align_of = |c: usize| match t.aligns.get(c).copied().unwrap_or(ColumnAlign::Auto) {
        ColumnAlign::Right => Alignment::TRAILING,
        ColumnAlign::Center => Alignment::CENTER,
        ColumnAlign::Left => Alignment::LEADING,
        ColumnAlign::Auto if numeric.get(c).copied().unwrap_or(false) => Alignment::TRAILING,
        ColumnAlign::Auto => Alignment::LEADING,
    };
    // `.tbl` 13 px in `.md` (line-height 1.58): cells 6 + 20.5 + 6 pt, rows 1 pt apart (33.5 pt).
    let cell = |s: &str, c: usize, header: bool, total: bool| {
        let weight = if header || total { FontWeight::Medium } else { FontWeight::Regular };
        let font = if numeric.get(c).copied().unwrap_or(false) { sage_font(13.0, weight).monospaced_digit() } else { sage_font(13.0, weight) };
        let (spacing, half) = css_leading(&font, 13.0 * MD_LINE_HEIGHT);
        inline_text(s)
            .font(font)
            .foreground(if header || total || c == 0 { p.tx } else { p.tx2 })
            .line_spacing(spacing)
            .padding_edges(Edges::HORIZONTAL, 10.0)
            .padding_edges(Edges::VERTICAL, 6.0 + half)
            .frame(FrameSpec::new().width(widths[c]).alignment(align_of(c)))
    };
    let row_view = |cells: &[String], header: bool, total: bool| -> View {
        HStack::new((0..widths.len()).map(|c| cell(cells.get(c).map_or("", |s| s.as_str()), c, header, total)).collect())
            .alignment(VAlign::Top)
            .spacing(0.0)
            .into_view()
    };
    let header_bg = if p.is_dark { p.bg2 } else { p.bg1 };
    let mut children = vec![row_view(&t.headers, true, false).background(header_bg)];
    for (i, r) in t.rows.iter().take(TABLE_MAX_ROWS).enumerate() {
        children.push(Rectangle::new().fill(p.bd).height(1.0));
        let total = is_total_row(t, i);
        let row = row_view(r, false, total);
        children.push(if total { row.background(p.bgh) } else { row });
    }
    if t.rows.len() > TABLE_MAX_ROWS {
        children.push(Rectangle::new().fill(p.bd).height(1.0));
        children.push(
            Text::verbatim(plural(Key::ChatTableMoreRows, (t.rows.len() - TABLE_MAX_ROWS) as i64))
                .font(sage_font(12.0, FontWeight::Regular))
                .foreground(p.tx3)
                .padding_edges(Edges::HORIZONTAL, 10.0)
                .padding_edges(Edges::VERTICAL, 6.0)
                .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)),
        );
    }
    let grid = VStack::new(children).alignment(HAlign::Leading).spacing(0.0).into_view();
    let body = if scrolls { ScrollView::horizontal(grid).shows_indicators(true).into_view() } else { grid };
    // CSS `border: 1px` sits outside the cells: inset the grid so the stroke covers none of them.
    body.padding(1.0).overlay(RoundedRectangle::new(Radius::MD).stroke_border(p.bd, 1.0)).clip_shape(RoundedRectangle::new(Radius::MD))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "## Сравнение\n\nТекст абзаца\nпродолжение.\n\n| Подход | Плюсы | Сумма |\n|:---|---|--:|\n| Кэш | быстро | 1 240 |\n| Индекс | точно | 420 |\n\n- один\n  - вложенный\n    1. глубже\n- [x] сделано\n- [ ] не сделано\n\n> [!note] Важно\n> вторая\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n---\n\n3. третий\n4) четвёртый\n\n~~~\nopen fence";

    #[test]
    fn full_parse_shapes() {
        let b = parse(FIXTURE);
        assert_eq!(b[0], ChatBlock::Heading { level: 2, text: "Сравнение".into() });
        assert_eq!(b[1], ChatBlock::Paragraph("Текст абзаца продолжение.".into()));
        let ChatBlock::Table(t) = &b[2] else { panic!("{:?}", b[2]) };
        assert_eq!(t.aligns, [ColumnAlign::Left, ColumnAlign::Auto, ColumnAlign::Right]);
        assert_eq!(t.rows.len(), 2);
        assert_eq!(b[3], ChatBlock::Item { marker: ListMarker::Bullet, depth: 0, text: "один".into() });
        assert_eq!(b[4], ChatBlock::Item { marker: ListMarker::Bullet, depth: 1, text: "вложенный".into() });
        assert_eq!(b[5], ChatBlock::Item { marker: ListMarker::Ordered(1), depth: 2, text: "глубже".into() });
        assert_eq!(b[6], ChatBlock::Item { marker: ListMarker::Task(true), depth: 0, text: "сделано".into() });
        assert_eq!(b[7], ChatBlock::Item { marker: ListMarker::Task(false), depth: 0, text: "не сделано".into() });
        assert_eq!(b[8], ChatBlock::Callout { kind: "note".into(), text: "Важно вторая".into() });
        assert_eq!(b[9], ChatBlock::Code { lang: Some("rust".into()), code: "fn main() {\n    println!(\"hi\");\n}".into(), closed: true });
        assert_eq!(b[10], ChatBlock::Divider);
        assert_eq!(b[11], ChatBlock::Item { marker: ListMarker::Ordered(3), depth: 0, text: "третий".into() });
        assert_eq!(b[12], ChatBlock::Item { marker: ListMarker::Ordered(4), depth: 0, text: "четвёртый".into() });
        assert_eq!(b[13], ChatBlock::Code { lang: None, code: "open fence".into(), closed: false });
        assert_eq!(b.len(), 14);
    }

    /// Streaming == final: every prefix, grown chunk by chunk from the previous prefix, parses exactly
    /// like a full parse of that prefix (both char-by-char and in uneven chunks).
    #[test]
    fn incremental_equals_full_for_every_prefix() {
        for src in [FIXTURE, "a\n|x|y|\n|-|-|\n|1|2|\nb", "#tag\n#\n# h\n- a\n -\n  - b\n```\n``\n```\nx", "p\n\n    - a\n  - b\n- c\n\n1. x\n   - y"] {
            for step in [1usize, 3, 7, 13] {
                let mut d = ParsedDoc::default();
                let mut cut = 0;
                while cut < src.len() {
                    cut = (cut + step).min(src.len());
                    while !src.is_char_boundary(cut) {
                        cut += 1;
                    }
                    d.update(&src[..cut]);
                    let full: Vec<ChatBlock> = parse(&src[..cut]);
                    let inc: Vec<ChatBlock> = d.blocks.iter().map(|b| (**b).clone()).collect();
                    assert_eq!(inc, full, "prefix {cut} step {step} of {src:?}");
                }
            }
        }
    }

    #[test]
    fn append_keeps_earlier_blocks_shared() {
        let mut d = ParsedDoc::parse("# H\n\nfirst para\n\nsecond");
        let before: Vec<Rc<ChatBlock>> = d.blocks.clone();
        let changed = d.update("# H\n\nfirst para\n\nsecond grows");
        assert_eq!(changed, 2);
        assert!(Rc::ptr_eq(&before[0], &d.blocks[0]) && Rc::ptr_eq(&before[1], &d.blocks[1]));
        // Non-append edit → full re-parse, still correct.
        d.update("other");
        assert_eq!(d.blocks.len(), 1);
    }

    #[test]
    fn inline_prep() {
        assert_eq!(prep_inline("см. [[Work/План.md]] и [[A|Б]]"), "см. [План](<Work/План.md>) и [Б](<A>)");
        assert_eq!(prep_inline("go https://x.io/a, ok"), "go <https://x.io/a>, ok");
        assert_eq!(prep_inline("[https://x.io](https://x.io) `https://y`"), "[https://x.io](https://x.io) `https://y`");
        assert_eq!(prep_inline("[t](Helpers/A B.md)"), "[t](<Helpers/A B.md>)");
        assert_eq!(link_kind("<Work/План.md>"), LinkKind::Note);
        assert_eq!(link_kind("Work/Meetings/"), LinkKind::Folder);
        assert_eq!(link_kind("https://x"), LinkKind::External);
        assert_eq!(clean_href("<a b.md>"), "a b.md");
    }

    #[test]
    fn table_columns_fill_or_scroll() {
        let t = TableData { headers: vec!["a".into(), "b".into()], aligns: vec![ColumnAlign::Auto; 2], rows: vec![] };
        let (w, scroll) = table_columns(&t, 600.0);
        assert!(!scroll && (w.iter().sum::<f64>() - 600.0).abs() < 1e-6);
        let wide = TableData { headers: (0..12).map(|i| format!("Колонка номер {i}")).collect(), aligns: vec![ColumnAlign::Auto; 12], rows: vec![] };
        assert!(table_columns(&wide, 600.0).1);
        assert!(is_numeric_cell("1 240 000") && !is_numeric_cell("Согласовано"));
    }
}
