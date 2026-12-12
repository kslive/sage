//! One indexed note. Its terms and text live packed in one [`Blob`] (file-backed: see
//! [`super::store`]); only the small per-note fields stay on the heap.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::SystemTime;

use chrono::{DateTime, FixedOffset, NaiveDate, Utc};

use super::links::{LinkKind, inline_tags, parse_links};
use super::store::{Blob, Store};
use super::{DateSource, dates, frontmatter, text};
use crate::RelPath;

pub const FIELD_TITLE: u8 = 1;
pub const FIELD_HEADING: u8 = 2;
pub const FIELD_TAG: u8 = 4;
pub const FIELD_PATH: u8 = 8;
pub const FIELD_BODY: u8 = 16;

#[derive(Debug, Clone)]
pub struct DocLink {
    pub kind: LinkKind,
    pub target: String,
    pub line: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermMatch {
    pub fields: u8,
    pub body_tf: u16,
    pub exact: bool,
}

#[derive(Debug)]
pub struct Doc {
    pub path: RelPath,
    pub title: String,
    pub title_lc: String,
    /// (lc byte offset, plain byte offset) per char — only when lowercasing changed byte lengths.
    lc_map: Option<Box<[(u32, u32)]>>,
    /// `[term ends: u32 LE × n][term meta: u32 LE × n = field mask | body tf << 8][stems, sorted]`
    /// `[plain][plain_lc, only when it differs from plain]`. `plain` = markdown-stripped text
    /// (`sage_core::markdown::plain_text`, as the 1.1.0 palette), `plain_lc` = lowercased per char.
    blob: Blob,
    n_terms: u32,
    stems_len: u32,
    plain_len: u32,
    lc_differs: bool,
    pub body_len: u32,
    pub tags: Vec<String>,
    pub name_date: Option<NaiveDate>,
    pub fm_date: Option<NaiveDate>,
    pub modified: SystemTime,
    pub size: u64,
    pub links: Vec<DocLink>,
}

impl Doc {
    /// Indexes `raw`; the packed terms + text go to `store` (heap when `None` or full).
    pub fn build(path: RelPath, raw: &str, modified: SystemTime, size: u64, store: Option<&Arc<Store>>) -> Doc {
        let title = path.stem().to_string();
        let fm = frontmatter::parse(raw);
        let plain = sage_core::markdown::plain_text(raw);
        let (plain_lc, lc_map) = lowercase_with_map(&plain);

        let mut terms: HashMap<String, (u8, u16)> = HashMap::new();
        let mut add = |stem: String, field: u8| {
            let e = terms.entry(stem).or_insert((0, 0));
            e.0 |= field;
            if field == FIELD_BODY {
                e.1 = e.1.saturating_add(1);
            }
        };
        for s in text::stems(&title) {
            add(s, FIELD_TITLE);
        }
        if let Some(parent) = path.parent() {
            for s in text::stems(parent.as_str()) {
                add(s, FIELD_PATH);
            }
        }
        let body_start = fm.as_ref().map(|f| f.range.end).unwrap_or(0);
        for line in raw[body_start..].lines() {
            let t = line.trim_start();
            if t.starts_with('#') && t.trim_start_matches('#').starts_with(' ') {
                for s in text::stems(t) {
                    add(s, FIELD_HEADING);
                }
            }
        }
        let mut tags: Vec<String> = fm.as_ref().map(|f| f.tags()).unwrap_or_default().into_iter().map(|t| t.to_lowercase()).collect();
        tags.extend(inline_tags(raw));
        tags.sort();
        tags.dedup();
        for t in &tags {
            for s in text::stems(t) {
                add(s, FIELD_TAG);
            }
        }
        let body_words = text::words(&plain);
        let body_len = body_words.len() as u32;
        for w in body_words {
            add(text::stem(&w.lower), FIELD_BODY);
        }
        let mut terms: Vec<(String, (u8, u16))> = terms.into_iter().collect();
        terms.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let n = terms.len();
        let stems_len: usize = terms.iter().map(|t| t.0.len()).sum();
        let lc_differs = plain_lc != plain;
        let mut packed = Vec::with_capacity(8 * n + stems_len + plain.len() + if lc_differs { plain_lc.len() } else { 0 });
        let mut end = 0u32;
        for (s, _) in &terms {
            end += s.len() as u32;
            packed.extend_from_slice(&end.to_le_bytes());
        }
        for (_, (f, tf)) in &terms {
            packed.extend_from_slice(&(*f as u32 | (*tf as u32) << 8).to_le_bytes());
        }
        for (s, _) in &terms {
            packed.extend_from_slice(s.as_bytes());
        }
        packed.extend_from_slice(plain.as_bytes());
        if lc_differs {
            packed.extend_from_slice(plain_lc.as_bytes());
        }

        let name_date = dates::date_in_text(path.name()).or_else(|| {
            let mut p = path.parent();
            while let Some(dir) = p {
                if dir.is_root() {
                    break;
                }
                if let Some(d) = dates::date_in_text(dir.name()) {
                    return Some(d);
                }
                p = dir.parent();
            }
            None
        });
        let fm_date = fm.as_ref().and_then(|f| f.date());
        let links = parse_links(raw).into_iter().map(|l| DocLink { kind: l.kind, target: l.target, line: l.line }).collect();
        Doc {
            title_lc: title.to_lowercase(),
            path,
            title,
            lc_map: lc_map.map(Vec::into_boxed_slice),
            blob: Blob::new(&packed, store),
            n_terms: n as u32,
            stems_len: stems_len as u32,
            plain_len: plain.len() as u32,
            lc_differs,
            body_len,
            tags,
            name_date,
            fm_date,
            modified,
            size,
            links,
        }
    }

    /// This note with its blob copied into `store` (compaction).
    pub fn moved_to(&self, store: &Arc<Store>) -> Doc {
        Doc {
            path: self.path.clone(),
            title: self.title.clone(),
            title_lc: self.title_lc.clone(),
            lc_map: self.lc_map.clone(),
            blob: self.blob.moved_to(store),
            n_terms: self.n_terms,
            stems_len: self.stems_len,
            plain_len: self.plain_len,
            lc_differs: self.lc_differs,
            body_len: self.body_len,
            tags: self.tags.clone(),
            name_date: self.name_date,
            fm_date: self.fm_date,
            modified: self.modified,
            size: self.size,
            links: self.links.clone(),
        }
    }

    fn str_at(&self, start: usize, len: usize) -> &str {
        // SAFETY: every section of the blob was written from a `&str` and starts/ends on its char
        // boundaries (term bounds are the stems' own lengths); blobs are immutable.
        unsafe { std::str::from_utf8_unchecked(&self.blob.bytes()[start..start + len]) }
    }

    fn u32_at(&self, i: usize) -> u32 {
        let b = &self.blob.bytes()[4 * i..4 * i + 4];
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }

    fn term(&self, i: usize) -> &str {
        let n = self.n_terms as usize;
        let start = if i == 0 { 0 } else { self.u32_at(i - 1) as usize };
        self.str_at(8 * n + start, self.u32_at(i) as usize - start)
    }

    /// (field mask, body term frequency) of term `i`.
    fn term_meta(&self, i: usize) -> (u8, u16) {
        let m = self.u32_at(self.n_terms as usize + i);
        (m as u8, (m >> 8) as u16)
    }

    /// Index of the first term ≥ `t`.
    fn lower_bound(&self, t: &str) -> usize {
        let (mut lo, mut hi) = (0, self.n_terms as usize);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.term(mid) < t { lo = mid + 1 } else { hi = mid }
        }
        lo
    }

    fn plain_start(&self) -> usize {
        8 * self.n_terms as usize + self.stems_len as usize
    }

    /// Markdown-stripped text.
    pub fn plain(&self) -> &str {
        self.str_at(self.plain_start(), self.plain_len as usize)
    }

    /// [`Doc::plain`] lowercased per character.
    pub fn plain_lc(&self) -> &str {
        if !self.lc_differs {
            return self.plain();
        }
        let start = self.plain_start() + self.plain_len as usize;
        self.str_at(start, self.blob.bytes().len() - start)
    }

    /// Byte range in `plain` of the range `s..e` of `plain_lc`.
    pub fn plain_range_of_lc(&self, s: usize, e: usize) -> (usize, usize) {
        match &self.lc_map {
            None => (s, e),
            Some(map) => {
                let to_plain = |x: usize| -> usize {
                    match map.binary_search_by_key(&(x as u32), |m| m.0) {
                        Ok(i) => map[i].1 as usize,
                        Err(i) => map.get(i).map(|m| m.1 as usize).unwrap_or(self.plain_len as usize),
                    }
                };
                (to_plain(s), to_plain(e))
            }
        }
    }

    pub fn match_term(&self, t: &str, title_only: bool) -> Option<TermMatch> {
        let wanted = |f: u8| !title_only || f & FIELD_TITLE != 0;
        let start = self.lower_bound(t);
        let n = self.n_terms as usize;
        if start < n && self.term(start) == t {
            let (f, tf) = self.term_meta(start);
            if wanted(f) {
                return Some(TermMatch { fields: f, body_tf: if title_only { 0 } else { tf }, exact: true });
            }
        }
        if t.chars().count() < 3 {
            return None;
        }
        let mut fields = 0u8;
        let mut tf = 0u16;
        for i in start..n {
            if !self.term(i).starts_with(t) {
                break;
            }
            let (f, n) = self.term_meta(i);
            if wanted(f) {
                fields |= f;
                tf = tf.saturating_add(n);
            }
        }
        (fields != 0).then_some(TermMatch { fields, body_tf: if title_only { 0 } else { tf }, exact: false })
    }

    pub fn primary_date(&self, off: FixedOffset) -> (NaiveDate, DateSource) {
        if let Some(d) = self.name_date {
            return (d, DateSource::Filename);
        }
        if let Some(d) = self.fm_date {
            return (d, DateSource::Frontmatter);
        }
        let dt: DateTime<Utc> = self.modified.into();
        (dt.with_timezone(&off).date_naive(), DateSource::Modified)
    }

    /// Snippet around the first word matching one of `terms` (stem equal, or word stem starting with
    /// a term of ≥ 3 chars), `before`/`after` chars of context, with the matched words highlighted.
    pub fn snippet(&self, terms: &[String], before: usize, after: usize) -> (String, Vec<(usize, usize)>) {
        let matches = |stem: &str| terms.iter().any(|t| stem == t || (t.chars().count() >= 3 && stem.starts_with(t.as_str())));
        let plain = self.plain();
        let words = text::words(plain);
        let hits: Vec<(usize, usize)> =
            words.iter().filter(|w| matches(&text::stem(&w.lower))).map(|w| (w.start, w.end)).take(200).collect();
        match hits.first() {
            Some(&(s, e)) => window(plain, s, e, before, after, &hits),
            None => {
                let end = plain.char_indices().nth(before + after).map(|(i, _)| i).unwrap_or(plain.len());
                (clean(&plain[..end]), Vec::new())
            }
        }
    }
}

fn clean(s: &str) -> String {
    s.replace(['\n', '\r', '\t'], " ")
}

/// `text[s..e]` with `before`/`after` chars of context, `…` where cut, newlines as spaces; the
/// highlights (absolute byte ranges) that fall inside are returned relative to the snippet.
pub fn window(text: &str, s: usize, e: usize, before: usize, after: usize, hl: &[(usize, usize)]) -> (String, Vec<(usize, usize)>) {
    let start = text[..s].char_indices().rev().nth(before.saturating_sub(1)).map(|(i, _)| i).unwrap_or(0);
    let start = if before == 0 { s } else { start };
    let end = text[e..].char_indices().nth(after).map(|(i, _)| e + i).unwrap_or(text.len());
    let prefix = if start > 0 { "…" } else { "" };
    let suffix = if end < text.len() { "…" } else { "" };
    let body = clean(&text[start..end]);
    let shift = prefix.len();
    let highlights =
        hl.iter().filter(|(a, b)| *a >= start && *b <= end).map(|(a, b)| (a - start + shift, b - start + shift)).collect();
    (format!("{prefix}{body}{suffix}"), highlights)
}

fn lowercase_with_map(s: &str) -> (String, Option<Vec<(u32, u32)>>) {
    let lc = s.to_lowercase();
    if lc.len() == s.len() && s.chars().zip(lc.chars()).all(|(a, b)| a.len_utf8() == b.len_utf8()) {
        // Same byte layout only if every char kept its width and the char counts match.
        if s.chars().count() == lc.chars().count() {
            return (lc, None);
        }
    }
    let mut out = String::with_capacity(s.len());
    let mut map = Vec::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        map.push((out.len() as u32, i as u32));
        out.extend(c.to_lowercase());
    }
    (out, Some(map))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(path: &str, text: &str) -> Doc {
        Doc::build(RelPath::new(path).unwrap(), text, SystemTime::UNIX_EPOCH, text.len() as u64, None)
    }

    #[test]
    fn fields_and_dates() {
        let store = Store::create().expect("store");
        let path = "Work/W/Meetings/2026-12-11 — планёрка.md";
        let raw = "---\ntags: [Work]\n---\n# Бюджет\nОбсудили встречи и #roadmap.\n";
        let rel = RelPath::new(path).unwrap();
        for d in [doc(path, raw), Doc::build(rel, raw, SystemTime::UNIX_EPOCH, 0, Some(&store))] {
            assert_eq!(d.name_date, NaiveDate::from_ymd_opt(2026, 12, 11));
            assert_eq!(d.tags, ["roadmap", "work"]);
            let m = d.match_term(&text::stem("бюджет"), false).unwrap();
            assert!(m.fields & FIELD_HEADING != 0);
            assert!(d.match_term(&text::stem("встреча"), false).is_some());
            assert!(d.match_term(&text::stem("meetings"), false).unwrap().fields & FIELD_PATH != 0);
            assert!(d.match_term(&text::stem("планерка"), true).is_some(), "ё folded, title field");
            assert!(d.match_term("бюдж", false).is_some_and(|m| !m.exact));
            assert!(d.match_term(&text::stem("бюджет"), true).is_none());
            assert!(d.match_term("zzz", false).is_none() && d.match_term("", false).is_none());
        }
    }

    #[test]
    fn packed_text_round_trips_in_the_store() {
        let store = Store::create().expect("store");
        let build = |path: &str, raw: &str| Doc::build(RelPath::new(path).unwrap(), raw, SystemTime::UNIX_EPOCH, 0, Some(&store));
        let d = build("a.md", "# План\nВстреча в **Пятницу** with Bob.");
        assert!(matches!(d.blob, Blob::Mapped { .. }));
        assert_eq!(d.plain_lc(), d.plain().to_lowercase());
        assert!(d.plain().contains("Пятницу") && d.lc_differs);
        let lower = build("b.md", "only lowercase words");
        assert!(!lower.lc_differs);
        assert_eq!(lower.plain_lc(), lower.plain());
        // Lowercasing that changes byte lengths keeps its offset map.
        let wide = build("c.md", "İstanbul Kİ");
        let pos = wide.plain_lc().find("k").unwrap();
        assert_eq!(&wide.plain()[wide.plain_range_of_lc(pos, pos + 1).0..], "Kİ");
        let fresh = Store::create().expect("store");
        let moved = d.moved_to(&fresh);
        assert_eq!((moved.plain(), moved.plain_lc()), (d.plain(), d.plain_lc()));
        assert_eq!(moved.match_term(&text::stem("встреча"), false), d.match_term(&text::stem("встреча"), false));
    }

    #[test]
    fn date_from_parent_folder() {
        let d = doc("Work/W/Meetings/11.12.2026/standup.md", "x");
        assert_eq!(d.name_date, NaiveDate::from_ymd_opt(2026, 12, 11));
        assert_eq!(d.primary_date(FixedOffset::east_opt(0).unwrap()).1, DateSource::Filename);
    }

    #[test]
    fn window_highlights() {
        let t = "one two three four five";
        let (s, h) = window(t, 8, 13, 4, 5, &[(8, 13)]);
        assert_eq!(s, "…two three four…");
        assert_eq!(&s[h[0].0..h[0].1], "three");
    }

    #[test]
    fn lc_map_handles_width_changes() {
        let (lc, map) = lowercase_with_map("İx");
        assert!(map.is_some());
        assert!(lc.ends_with('x'));
        let (_, none) = lowercase_with_map("ПЛАН Plan");
        assert!(none.is_none());
    }
}
