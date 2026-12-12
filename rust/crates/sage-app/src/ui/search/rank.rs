//! Palette result composition (pure, runs on the palette worker). The 1.1.0 rows come first and
//! unchanged (`SearchIndex::palette`: substring on plain text or title, tree order, ≤ 20, snippet
//! −30/+50); 2.0 appends, while the list has room, notes whose date matches a date expression
//! («вчера», «за ноябрь», `2026-11-03`), then notes and folders whose NAME matches loosely (all
//! words, fuzzy subsequence, one typo) — the rows 1.1.0 missed.

use std::collections::HashSet;
use std::time::SystemTime;

use chrono::{DateTime, FixedOffset};
use kit_platform::http::CancelToken;
use sage_vault::search::text::fold;
use sage_vault::search::{DateRange, PALETTE_LIMIT, PALETTE_TITLE_SNIPPET, PaletteHit, SearchIndex};
use sage_vault::{NodeKind, RelPath, TreeSnapshot};

/// What a row opens: a note in the editor or a folder revealed in the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowKind {
    Note,
    Folder,
}

/// One palette row (1.1.0 `SearchResult` + kind).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteRow {
    pub kind: RowKind,
    pub path: RelPath,
    pub title: String,
    /// Parent folder relative to the vault, `/` for the root (1.1.0 `relativePath`).
    pub folder: String,
    pub snippet: String,
}

impl PaletteRow {
    pub fn from_hit(h: PaletteHit) -> PaletteRow {
        PaletteRow { kind: RowKind::Note, path: h.path, title: h.title, folder: h.folder, snippet: h.snippet }
    }

    /// The folder this row reveals: a folder row itself, a note's parent.
    pub fn reveal_target(&self) -> RelPath {
        match self.kind {
            RowKind::Folder => self.path.clone(),
            RowKind::Note => self.path.parent().unwrap_or_else(RelPath::root),
        }
    }
}

/// 1.1.0 `relativePath(url.deletingLastPathComponent())`: parent folder, `/` for the root.
pub fn folder_label(p: &RelPath) -> String {
    match p.parent() {
        Some(parent) if !parent.is_root() => parent.as_str().to_owned(),
        _ => "/".to_owned(),
    }
}

/// Folded names of the snapshot's notes and folders, rebuilt only when the tree generation changes.
#[derive(Default)]
pub struct NameCache {
    generation: Option<u64>,
    entries: Vec<NameEntry>,
}

struct NameEntry {
    kind: RowKind,
    path: RelPath,
    title: String,
    folded: String,
    words: Vec<String>,
    modified: SystemTime,
}

impl NameCache {
    pub fn sync(&mut self, snap: &TreeSnapshot) {
        if self.generation == Some(snap.generation) {
            return;
        }
        self.entries.clear();
        for (_, n) in snap.nodes() {
            if n.path.is_root() {
                continue;
            }
            let title = n.display_name().to_owned();
            let folded = fold(&title);
            let words = split_words(&folded);
            let kind = if n.kind == NodeKind::Note { RowKind::Note } else { RowKind::Folder };
            let modified = if n.kind == NodeKind::Note { n.modified } else { n.newest_descendant };
            self.entries.push(NameEntry { kind, path: n.path.clone(), title, folded, words, modified });
        }
        self.generation = Some(snap.generation);
    }
}

fn split_words(folded: &str) -> Vec<String> {
    folded.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// The palette list for `query` (raw field text): 1.1.0 rows, then date rows, then name rows,
/// at most [`PALETTE_LIMIT`]. Empty when cancelled.
pub fn compose(
    index: &SearchIndex,
    names: &NameCache,
    query: &str,
    now: DateTime<FixedOffset>,
    cancel: &CancelToken,
) -> Vec<PaletteRow> {
    let q = sage_core::formatting::normalized_search_key(query);
    if q.is_empty() {
        return Vec::new();
    }
    let mut rows: Vec<PaletteRow> = index.palette(&q, cancel).into_iter().map(PaletteRow::from_hit).collect();
    if cancel.is_cancelled() {
        return Vec::new();
    }
    let mut seen: HashSet<RelPath> = rows.iter().map(|r| r.path.clone()).collect();
    let room = |rows: &Vec<PaletteRow>| rows.len() < PALETTE_LIMIT;

    if room(&rows)
        && let Some(range) = DateRange::parse(&q, now)
    {
        for hit in index.find_by_date(range, None) {
            if !room(&rows) {
                break;
            }
            if seen.insert(hit.path.clone()) {
                rows.push(PaletteRow {
                    kind: RowKind::Note,
                    folder: folder_label(&hit.path),
                    snippet: hit.date.to_string(),
                    path: hit.path,
                    title: hit.title,
                });
            }
        }
    }
    if cancel.is_cancelled() {
        return Vec::new();
    }

    if room(&rows) {
        let fq = fold(&q);
        let q_words = split_words(&fq);
        let mut scored: Vec<(u32, &NameEntry)> = names
            .entries
            .iter()
            .filter(|e| !seen.contains(&e.path))
            .filter_map(|e| name_score(&fq, &q_words, &e.folded, &e.words).map(|s| (s, e)))
            .collect();
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.modified.cmp(&a.1.modified))
                .then_with(|| a.1.path.cmp(&b.1.path))
        });
        for (_, e) in scored {
            if !room(&rows) {
                break;
            }
            if !seen.insert(e.path.clone()) {
                continue;
            }
            let snippet = match e.kind {
                RowKind::Note => index.preview(&e.path, PALETTE_TITLE_SNIPPET).unwrap_or_default(),
                RowKind::Folder => String::new(),
            };
            rows.push(PaletteRow { kind: e.kind, path: e.path.clone(), title: e.title.clone(), folder: folder_label(&e.path), snippet });
        }
    }
    if cancel.is_cancelled() { Vec::new() } else { rows }
}

/// Recents rows (stored `sage.search.recents` → existing notes, else the newest notes).
pub fn recents(index: &SearchIndex, stored: &[String]) -> Vec<PaletteRow> {
    index.recents(stored).into_iter().map(PaletteRow::from_hit).collect()
}

/// How well a name matches the folded query (`None` = no match). Higher is better:
/// exact 1000 > prefix 900 > word prefix 800 > substring 700 > every query word found 600 >
/// typo-tolerant word 400–500 > fuzzy subsequence 100–300.
pub fn name_score(q: &str, q_words: &[String], name: &str, name_words: &[String]) -> Option<u32> {
    if q.is_empty() || name.is_empty() {
        return None;
    }
    let len_gap = (name.chars().count().saturating_sub(q.chars().count())).min(99) as u32;
    if name == q {
        return Some(1000);
    }
    if name.starts_with(q) {
        return Some(900 - len_gap);
    }
    if let Some(pos) = name.find(q) {
        let at_word = name[..pos].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        return Some(if at_word { 800 } else { 700 } - len_gap);
    }
    if q_words.len() > 1 && q_words.iter().all(|w| name_words.iter().any(|nw| nw.contains(w.as_str()))) {
        return Some(600 - len_gap);
    }
    if let Some(s) = typo_score(q_words, name_words) {
        return Some(s);
    }
    subsequence_score(q, name)
}

/// Every query word ≥ 4 chars within one edit (two from 8 chars) of some name word, by prefix of the
/// same length («встерча» → «встреча», «meetng» → «meetings»). Short words must match as prefixes.
fn typo_score(q_words: &[String], name_words: &[String]) -> Option<u32> {
    if q_words.is_empty() || !q_words.iter().any(|w| w.chars().count() >= 4) {
        return None;
    }
    let mut total_edits = 0u32;
    for w in q_words {
        let wc: Vec<char> = w.chars().collect();
        let max = if wc.len() >= 8 { 2 } else if wc.len() >= 4 { 1 } else { 0 };
        let best = name_words
            .iter()
            .filter_map(|nw| {
                let nc: Vec<char> = nw.chars().collect();
                // Compare against the name word and its prefix of the query word's length (± 1).
                let lens = [wc.len().saturating_sub(1), wc.len(), wc.len() + 1];
                lens.iter()
                    .filter(|&&l| l > 0 && l <= nc.len())
                    .filter_map(|&l| bounded_edits(&wc, &nc[..l], max))
                    .min()
            })
            .min()?;
        total_edits += best;
    }
    Some(500 - (total_edits * 50).min(100))
}

/// Optimal-string-alignment distance (adjacent transpositions count 1) when ≤ `max`.
fn bounded_edits(a: &[char], b: &[char], max: u32) -> Option<u32> {
    if a.len().abs_diff(b.len()) as u32 > max {
        return None;
    }
    let (n, m) = (a.len(), b.len());
    let mut prev2 = vec![0u32; m + 1];
    let mut prev: Vec<u32> = (0..=m as u32).collect();
    let mut cur = vec![0u32; m + 1];
    for i in 1..=n {
        cur[0] = i as u32;
        let mut row_min = cur[0];
        for j in 1..=m {
            let cost = u32::from(a[i - 1] != b[j - 1]);
            let mut v = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(prev2[j - 2] + 1);
            }
            cur[j] = v;
            row_min = row_min.min(v);
        }
        if row_min > max {
            return None;
        }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut cur);
    }
    (prev[m] <= max).then_some(prev[m])
}

/// Query characters (≥ 3, spaces ignored) in order inside the name. Accepted when the matched span
/// is tight (≤ 2·len + 2) or every matched character starts a word (acronyms: «пнк» → «План на
/// квартал»). Score rewards word starts and consecutive runs.
fn subsequence_score(q: &str, name: &str) -> Option<u32> {
    let qc: Vec<char> = q.chars().filter(|c| !c.is_whitespace()).collect();
    if qc.len() < 3 {
        return None;
    }
    let nc: Vec<char> = name.chars().collect();
    let word_start = |i: usize| i == 0 || !nc[i - 1].is_alphanumeric();
    // Leftmost match, then tighten from the end backwards (fzf v1).
    let mut qi = 0;
    let mut end = None;
    for (i, &c) in nc.iter().enumerate() {
        if c == qc[qi] {
            qi += 1;
            if qi == qc.len() {
                end = Some(i);
                break;
            }
        }
    }
    let end = end?;
    let mut qi = qc.len();
    let mut start = end;
    let mut positions = Vec::with_capacity(qc.len());
    for i in (0..=end).rev() {
        if nc[i] == qc[qi - 1] {
            qi -= 1;
            positions.push(i);
            start = i;
            if qi == 0 {
                break;
            }
        }
    }
    positions.reverse();
    let span = end - start + 1;
    let starts = positions.iter().filter(|&&i| word_start(i)).count();
    let consecutive = positions.windows(2).filter(|w| w[1] == w[0] + 1).count();
    let acronym = starts == positions.len();
    if span > 2 * qc.len() + 2 && !acronym {
        return None;
    }
    let raw = 100 + 30 * starts as u32 + 15 * consecutive as u32;
    let penalty = (span - qc.len()) as u32 * 3;
    Some(raw.saturating_sub(penalty).clamp(100, 300))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(q: &str, name: &str) -> Option<u32> {
        let (fq, fname) = (fold(q), fold(name));
        name_score(&fq, &split_words(&fq), &fname, &split_words(&fname))
    }

    #[test]
    fn tiers_are_ordered() {
        let exact = score("roadmap", "Roadmap").unwrap();
        let prefix = score("road", "Roadmap").unwrap();
        let word = score("map", "Road map").unwrap();
        let sub = score("dma", "Roadmap").unwrap();
        let words = score("квартал план", "План на квартал").unwrap();
        let typo = score("встерча", "Встреча с командой").unwrap();
        let fuzzy = score("rdmp", "Roadmap").unwrap();
        assert!(exact > prefix && prefix > word && word > sub && sub > words && words > typo && typo > fuzzy, "{exact} {prefix} {word} {sub} {words} {typo} {fuzzy}");
    }

    #[test]
    fn fuzzy_rejects_scattered_letters() {
        assert_eq!(score("ae", "a very long name with an e"), None);
        assert!(score("пнк", "План на квартал").is_some(), "acronym");
        assert!(score("mtg", "Meeting").is_some());
        assert_eq!(score("x", "xylophone fox"), Some(900 - 12), "single char only as prefix/substring");
        assert_eq!(score("q", "Roadmap"), None);
    }

    #[test]
    fn typos_need_four_chars() {
        assert!(score("meetng", "Meetings 2026").is_some());
        assert!(score("встреча", "Встерча").is_some(), "transposition");
        assert_eq!(score("cat", "Cut"), None);
    }

    #[test]
    fn yo_is_folded() {
        assert_eq!(score("ещё", "Еще одна"), score("еще", "Еще одна"));
    }

    #[test]
    fn edits_bound() {
        let c = |s: &str| s.chars().collect::<Vec<_>>();
        assert_eq!(bounded_edits(&c("abcd"), &c("abdc"), 1), Some(1));
        assert_eq!(bounded_edits(&c("abcd"), &c("xyzw"), 1), None);
        assert_eq!(bounded_edits(&c("abc"), &c("abc"), 0), Some(0));
    }

    #[test]
    fn folder_labels() {
        assert_eq!(folder_label(&RelPath::new("a.md").unwrap()), "/");
        assert_eq!(folder_label(&RelPath::new("Work/U/a.md").unwrap()), "Work/U");
        let row = PaletteRow {
            kind: RowKind::Note,
            path: RelPath::new("Work/a.md").unwrap(),
            title: "a".into(),
            folder: "Work".into(),
            snippet: String::new(),
        };
        assert_eq!(row.reveal_target().as_str(), "Work");
    }
}
