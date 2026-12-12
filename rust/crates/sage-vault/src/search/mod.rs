//! Vault search index (W04, owner SageTools): palette matching (1.1.0 `SearchViewModel` rules),
//! tool search (tokenised, ru/en stemming, ranked, filtered), `find_by_date`, tags, links, palette
//! recents. Built on a worker at vault open, updated from `VaultEvent`s. API: `ARCHITECTURE.md` §6.4.

pub mod dates;
pub mod frontmatter;
pub mod links;
pub mod recents;
pub mod text;

mod doc;
mod store;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use chrono::{FixedOffset, NaiveDate};
use kit_platform::http::CancelToken;
use serde::{Deserialize, Serialize};

pub use dates::DateRange;
pub use links::{LinkKind, RawLink};

use crate::{RelPath, Vault, VaultEvent};
use doc::{Doc, FIELD_HEADING, FIELD_PATH, FIELD_TAG, FIELD_TITLE};

/// Search mode of [`SearchQuery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    /// Words, ru/en stemmed, all words required (falls back to any word when nothing has all).
    #[default]
    Fts,
    /// Case-insensitive regular expression over the title and the note's plain text.
    Regex,
    /// Words / substring in the note title only.
    Title,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchQuery {
    pub text: String,
    pub mode: SearchMode,
    /// Only notes under this folder (or exactly this note).
    pub under: Option<RelPath>,
    /// Every tag must be present (case-insensitive, `#` optional).
    pub tags: Vec<String>,
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
    pub offset: usize,
    pub limit: usize,
    /// UTC offset (seconds) for turning mtimes into days in date filters.
    pub tz_offset_secs: i32,
}

impl SearchQuery {
    pub fn new(text: impl Into<String>) -> SearchQuery {
        SearchQuery {
            text: text.into(),
            mode: SearchMode::Fts,
            under: None,
            tags: Vec::new(),
            date_from: None,
            date_to: None,
            offset: 0,
            limit: 10,
            tz_offset_secs: chrono::Local::now().offset().local_minus_utc(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub path: RelPath,
    pub title: String,
    pub snippet: String,
    /// Byte ranges inside `snippet` of the matched words.
    pub highlights: Vec<(usize, usize)>,
    pub score: f32,
    pub modified: SystemTime,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SearchPage {
    pub hits: Vec<SearchHit>,
    pub total: usize,
    pub has_more: bool,
    /// No note had every word; these hits contain some of them.
    pub partial_match: bool,
    /// Query problem (invalid regex), hits are empty.
    pub error: Option<String>,
}

/// One palette row (1.1.0 `SearchResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaletteHit {
    pub path: RelPath,
    pub title: String,
    /// Parent folder relative to the vault, `/` for the root (1.1.0 `relativePath`).
    pub folder: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateSource {
    /// A date in the file name (or the nearest dated parent folder name).
    Filename,
    /// Frontmatter `date` / `created`.
    Frontmatter,
    /// File modification time.
    Modified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DateHit {
    pub path: RelPath,
    pub title: String,
    pub date: NaiveDate,
    pub source: DateSource,
    pub modified: SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkOut {
    pub kind: LinkKind,
    /// As written (decoded).
    pub target: String,
    /// Resolved note, None = broken link.
    pub path: Option<RelPath>,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkIn {
    pub from: RelPath,
    pub kind: LinkKind,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Links {
    pub outgoing: Vec<LinkOut>,
    pub incoming: Vec<LinkIn>,
}

#[derive(Default)]
struct State {
    docs: HashMap<RelPath, Arc<Doc>>,
    /// Notes in tree order (snapshot order: folders first, then name).
    order: Vec<RelPath>,
}

struct Inner {
    vault: Vault,
    state: RwLock<State>,
    /// Where new docs put their packed text (created on the first build; `None` → heap).
    store: Mutex<Option<Arc<store::Store>>>,
    ready: AtomicBool,
    synced_generation: AtomicU64,
    tx: Mutex<Option<Sender<()>>>,
    subscription: Mutex<Option<crate::Subscription>>,
    ready_wait: (Mutex<()>, std::sync::Condvar),
}

/// Garbage of replaced notes in the blob file that triggers a compaction (when it also exceeds
/// the live bytes).
const COMPACT_GARBAGE: u64 = 32 << 20;

/// The vault's search index. Cheap to clone; every query is a read of the in-memory index (call off
/// main). Updated by its own worker thread from vault events; [`SearchIndex::refresh`] applies a
/// known change synchronously (the tool layer calls it after each write).
#[derive(Clone)]
pub struct SearchIndex {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for SearchIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchIndex").field("ready", &self.ready()).finish()
    }
}

/// 1.1.0 palette: at most 20 results.
pub const PALETTE_LIMIT: usize = 20;
/// 1.1.0 palette: a title-only hit shows the first 80 chars of the plain text.
pub const PALETTE_TITLE_SNIPPET: usize = 80;

impl SearchIndex {
    /// Starts the index worker (initial build + live updates from the vault's events).
    pub fn new(vault: &Vault) -> SearchIndex {
        let index = SearchIndex::unstarted(vault);
        let (tx, rx) = channel::<()>();
        *index.inner.tx.lock().expect("tx") = Some(tx.clone());
        let weak = Arc::downgrade(&index.inner);
        std::thread::Builder::new()
            .name("sage-search-index".into())
            .spawn(move || worker(weak, rx))
            .expect("spawn search index worker");
        let sub_tx = Mutex::new(tx.clone());
        let sub = vault.subscribe(Arc::new(move |e: &VaultEvent| {
            if matches!(e, VaultEvent::TreeChanged { .. } | VaultEvent::NoteChangedOnDisk(_)) {
                let _ = sub_tx.lock().map(|t| t.send(()));
            }
        }));
        *index.inner.subscription.lock().expect("sub") = Some(sub);
        let _ = tx.send(());
        index
    }

    /// Builds the index synchronously on the calling thread (tests, eval, tools before the worker
    /// is ready). No live updates: call [`SearchIndex::sync`] / [`SearchIndex::refresh`].
    pub fn build_blocking(vault: &Vault) -> SearchIndex {
        vault.wait_ready(Duration::from_secs(30));
        let index = SearchIndex::unstarted(vault);
        index.sync();
        index
    }

    fn unstarted(vault: &Vault) -> SearchIndex {
        SearchIndex {
            inner: Arc::new(Inner {
                vault: vault.clone(),
                state: RwLock::new(State::default()),
                ready: AtomicBool::new(false),
                synced_generation: AtomicU64::new(0),
                tx: Mutex::new(None),
                store: Mutex::new(None),
                subscription: Mutex::new(None),
                ready_wait: (Mutex::new(()), std::sync::Condvar::new()),
            }),
        }
    }

    /// True once the index reflects a built vault snapshot.
    pub fn ready(&self) -> bool {
        self.inner.ready.load(Ordering::Acquire)
    }

    /// Blocks until [`SearchIndex::ready`] or `timeout`; returns `ready()`.
    pub fn wait_ready(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let (lock, cv) = &self.inner.ready_wait;
        let mut g = lock.lock().expect("ready lock");
        while !self.ready() {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            g = cv.wait_timeout(g, deadline - now).expect("ready wait").0;
        }
        self.ready()
    }

    /// Number of indexed notes.
    pub fn len(&self) -> usize {
        self.inner.state.read().expect("state").docs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Brings the index in line with the vault's current snapshot (new/changed/removed notes),
    /// re-reading only notes whose mtime or size changed. Blocking.
    pub fn sync(&self) {
        self.inner.sync();
    }

    /// Re-reads `paths` now (notes written by the tool layer), dropping the ones that no longer
    /// exist. Paths that are folders refresh every note under them.
    pub fn refresh(&self, paths: &[RelPath]) {
        self.inner.refresh(paths);
    }

    /// 1.1.0 palette semantics (`SearchViewModel.swift:49-82`): normalized query (trim + lowercase),
    /// a note matches when its lowercased plain text contains the query (snippet −30/+50 chars
    /// around the first hit) or, failing that, its lowercased title does (snippet = first 80 chars of
    /// the plain text); notes in tree order; stop at 20.
    pub fn palette(&self, query: &str, cancel: &CancelToken) -> Vec<PaletteHit> {
        let q = sage_core::formatting::normalized_search_key(query);
        if q.is_empty() {
            return Vec::new();
        }
        let st = self.inner.state.read().expect("state");
        let mut out = Vec::new();
        for p in &st.order {
            if cancel.is_cancelled() {
                return Vec::new();
            }
            let Some(d) = st.docs.get(p) else { continue };
            let title_hit = d.title_lc.contains(&q);
            if let Some(pos) = d.plain_lc().find(&q) {
                let (s, e) = d.plain_range_of_lc(pos, pos + q.len());
                out.push(palette_hit(d, palette_snippet(d.plain(), s, e)));
            } else if title_hit {
                let snippet = plain_prefix(d, PALETTE_TITLE_SNIPPET);
                out.push(palette_hit(d, snippet));
            }
            if out.len() >= PALETTE_LIMIT {
                break;
            }
        }
        out
    }

    /// The first `chars` characters of a note's indexed plain text (the palette's title-hit
    /// snippet); None when the note is not indexed.
    pub fn preview(&self, p: &RelPath, chars: usize) -> Option<String> {
        let st = self.inner.state.read().expect("state");
        st.docs.get(p).map(|d| plain_prefix(d, chars))
    }

    /// Palette «Недавние»: the stored recents (`sage.search.recents`, see [`recents`]) that still
    /// exist in this vault; when none are stored, the 6 most recently modified notes.
    pub fn recents(&self, stored: &[String]) -> Vec<PaletteHit> {
        let st = self.inner.state.read().expect("state");
        let root = self.inner.vault.root().to_path_buf();
        let mut out: Vec<PaletteHit> = recents::for_vault(stored, &root)
            .into_iter()
            .filter_map(|p| st.docs.get(&p).map(|d| palette_hit(d, String::new())))
            .collect();
        if out.is_empty() && stored.iter().all(|s| !recents::belongs_to(s, &root)) {
            let mut docs: Vec<&Arc<Doc>> = st.docs.values().collect();
            docs.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.path.cmp(&b.path)));
            out = docs.into_iter().take(recents::MAX_RECENTS).map(|d| palette_hit(d, String::new())).collect();
        }
        out
    }

    /// Tool search: see [`SearchMode`]. Ranked by score (title > heading/tag > folder > body,
    /// BM25-style body weight), ties → newer first, then path.
    pub fn search(&self, q: &SearchQuery, cancel: &CancelToken) -> SearchPage {
        let st = self.inner.state.read().expect("state");
        let offset = chrono::FixedOffset::east_opt(q.tz_offset_secs).unwrap_or(utc());
        let tags: Vec<String> = q.tags.iter().map(|t| norm_tag(t)).filter(|t| !t.is_empty()).collect();
        let filter = |d: &Doc| -> bool {
            if let Some(u) = &q.under
                && !u.is_root() && !d.path.starts_with(u) {
                    return false;
                }
            if !tags.iter().all(|t| d.tags.iter().any(|dt| dt == t)) {
                return false;
            }
            if q.date_from.is_some() || q.date_to.is_some() {
                let (date, _) = d.primary_date(offset);
                if q.date_from.is_some_and(|f| date < f) || q.date_to.is_some_and(|t| date > t) {
                    return false;
                }
            }
            true
        };
        let limit = q.limit.max(1);
        let mut scored: Vec<(f32, &Arc<Doc>, Vec<String>)> = Vec::new();
        let mut partial = false;
        match q.mode {
            SearchMode::Regex => {
                let re = match regex::RegexBuilder::new(&q.text).case_insensitive(true).size_limit(1 << 20).build() {
                    Ok(r) => r,
                    Err(e) => return SearchPage { error: Some(format!("invalid regex: {e}")), ..SearchPage::default() },
                };
                for p in &st.order {
                    if cancel.is_cancelled() {
                        return SearchPage::default();
                    }
                    let Some(d) = st.docs.get(p) else { continue };
                    if !filter(d) {
                        continue;
                    }
                    let title = re.is_match(&d.title);
                    let body = re.find_iter(d.plain()).take(1000).count();
                    if title || body > 0 {
                        scored.push(((title as u8 as f32) * 4.0 + (1.0 + body as f32).ln(), d, Vec::new()));
                    }
                }
            }
            SearchMode::Title | SearchMode::Fts => {
                let terms = query_terms(&q.text);
                let title_mode = q.mode == SearchMode::Title;
                let q_lc = sage_core::formatting::normalized_search_key(&q.text);
                if terms.is_empty() && !(title_mode && !q_lc.is_empty()) {
                    return SearchPage { error: Some("empty query".into()), ..SearchPage::default() };
                }
                let candidates: Vec<&Arc<Doc>> =
                    st.order.iter().filter_map(|p| st.docs.get(p)).filter(|d| filter(d)).collect();
                if cancel.is_cancelled() {
                    return SearchPage::default();
                }
                let n_docs = st.docs.len().max(1) as f32;
                let avg_len = (st.docs.values().map(|d| d.body_len as f64).sum::<f64>() / n_docs as f64).max(1.0) as f32;
                // Per term: matches in each candidate.
                let mut per_doc: Vec<Vec<Option<doc::TermMatch>>> = vec![Vec::with_capacity(terms.len()); candidates.len()];
                let mut df = vec![0usize; terms.len()];
                for (ti, t) in terms.iter().enumerate() {
                    for (di, d) in candidates.iter().enumerate() {
                        let m = d.match_term(t, title_mode);
                        if m.is_some() {
                            df[ti] += 1;
                        }
                        per_doc[di].push(m);
                    }
                }
                let score_of = |d: &Doc, ms: &[Option<doc::TermMatch>]| -> f32 {
                    let mut s = 0.0;
                    for (ti, m) in ms.iter().enumerate() {
                        let Some(m) = m else { continue };
                        let idf = ((n_docs - df[ti] as f32 + 0.5) / (df[ti] as f32 + 0.5) + 1.0).ln();
                        let mut field = 0.0;
                        if m.fields & FIELD_TITLE != 0 {
                            field += 4.0;
                        }
                        if m.fields & (FIELD_HEADING | FIELD_TAG) != 0 {
                            field += 2.0;
                        }
                        if m.fields & FIELD_PATH != 0 {
                            field += 1.0;
                        }
                        let tf = m.body_tf as f32;
                        let body = if tf > 0.0 { tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * d.body_len as f32 / avg_len)) } else { 0.0 };
                        s += idf * (field + body) * if m.exact { 1.0 } else { 0.6 };
                    }
                    s
                };
                let all = |ms: &[Option<doc::TermMatch>]| ms.iter().all(Option::is_some);
                for (di, d) in candidates.iter().enumerate() {
                    let ms = &per_doc[di];
                    let sub = title_mode && !q_lc.is_empty() && d.title_lc.contains(&q_lc);
                    if (!terms.is_empty() && all(ms)) || sub {
                        let mut s = score_of(d, ms);
                        if sub {
                            s += 2.0 + if d.title_lc == q_lc { 4.0 } else { 0.0 };
                        }
                        scored.push((s, d, terms.clone()));
                    }
                }
                if scored.is_empty() && terms.len() > 1 && !title_mode {
                    partial = true;
                    for (di, d) in candidates.iter().enumerate() {
                        let ms = &per_doc[di];
                        let hits = ms.iter().filter(|m| m.is_some()).count();
                        if hits > 0 {
                            let matched: Vec<String> =
                                terms.iter().zip(ms).filter(|(_, m)| m.is_some()).map(|(t, _)| t.clone()).collect();
                            scored.push((score_of(d, ms) * hits as f32 / terms.len() as f32, d, matched));
                        }
                    }
                }
            }
        }
        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.1.modified.cmp(&a.1.modified))
                .then_with(|| a.1.path.cmp(&b.1.path))
        });
        let total = scored.len();
        let page: Vec<SearchHit> = scored
            .iter()
            .skip(q.offset)
            .take(limit)
            .map(|(score, d, terms)| {
                let (snippet, highlights) = match q.mode {
                    SearchMode::Regex => regex_snippet(d, &q.text),
                    _ => d.snippet(terms, 60, 140),
                };
                SearchHit { path: d.path.clone(), title: d.title.clone(), snippet, highlights, score: *score, modified: d.modified }
            })
            .collect();
        SearchPage { has_more: q.offset + page.len() < total, hits: page, total, partial_match: partial, error: None }
    }

    /// Notes whose date falls in `range`, optionally under a folder. The date of a note is, in this
    /// order: a date in its file name (or nearest dated parent folder), frontmatter `date`/`created`,
    /// its modification day (in `range`'s offset). Newest first, then path.
    pub fn find_by_date(&self, range: DateRange, under: Option<&RelPath>) -> Vec<DateHit> {
        let st = self.inner.state.read().expect("state");
        let off = range.offset();
        let mut out: Vec<DateHit> = st
            .order
            .iter()
            .filter_map(|p| st.docs.get(p))
            .filter(|d| under.is_none_or(|u| u.is_root() || d.path.starts_with(u)))
            .filter_map(|d| {
                let (date, source) = d.primary_date(off);
                range.contains(date).then(|| DateHit {
                    path: d.path.clone(),
                    title: d.title.clone(),
                    date,
                    source,
                    modified: d.modified,
                })
            })
            .collect();
        out.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.path.cmp(&b.path)));
        out
    }

    /// Tags (frontmatter + inline `#tags`, lowercased) with note counts, most used first.
    pub fn tags(&self, under: Option<&RelPath>) -> Vec<(String, u32)> {
        let st = self.inner.state.read().expect("state");
        let mut counts: HashMap<&str, u32> = HashMap::new();
        for d in st.docs.values().filter(|d| under.is_none_or(|u| u.is_root() || d.path.starts_with(u))) {
            for t in &d.tags {
                *counts.entry(t.as_str()).or_default() += 1;
            }
        }
        let mut v: Vec<(String, u32)> = counts.into_iter().map(|(k, c)| (k.to_string(), c)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v
    }

    /// Notes carrying `tag` (case-insensitive, `#` optional), in tree order.
    pub fn notes_with_tag(&self, tag: &str) -> Vec<RelPath> {
        let t = norm_tag(tag);
        let st = self.inner.state.read().expect("state");
        st.order.iter().filter(|p| st.docs.get(*p).is_some_and(|d| d.tags.contains(&t))).cloned().collect()
    }

    /// Outgoing links of `p` (resolved where possible) and notes linking to `p`.
    pub fn links(&self, p: &RelPath) -> Links {
        let st = self.inner.state.read().expect("state");
        let resolver = Resolver::new(&st);
        let outgoing = st
            .docs
            .get(p)
            .map(|d| {
                d.links
                    .iter()
                    .map(|l| LinkOut { kind: l.kind, target: l.target.clone(), path: resolver.resolve(&d.path, l.kind, &l.target), line: l.line })
                    .collect()
            })
            .unwrap_or_default();
        let mut incoming = Vec::new();
        for from in &st.order {
            let Some(d) = st.docs.get(from) else { continue };
            for l in &d.links {
                if resolver.resolve(&d.path, l.kind, &l.target).as_ref() == Some(p) {
                    incoming.push(LinkIn { from: d.path.clone(), kind: l.kind, line: l.line });
                }
            }
        }
        Links { outgoing, incoming }
    }

    /// Resolves a link `target` written in note `from` the way [`SearchIndex::links`] does.
    pub fn resolve_link(&self, from: &RelPath, kind: LinkKind, target: &str) -> Option<RelPath> {
        let st = self.inner.state.read().expect("state");
        Resolver::new(&st).resolve(from, kind, target)
    }
}

fn utc() -> FixedOffset {
    FixedOffset::east_opt(0).expect("utc")
}

fn norm_tag(t: &str) -> String {
    t.trim().trim_start_matches('#').to_lowercase()
}

fn plain_prefix(d: &Doc, chars: usize) -> String {
    d.plain().chars().take(chars).collect()
}

fn palette_hit(d: &Doc, snippet: String) -> PaletteHit {
    let folder = d.path.parent().filter(|p| !p.is_root()).map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    PaletteHit { path: d.path.clone(), title: d.title.clone(), folder, snippet }
}

/// `"…" + text[start−30 chars ..< end+50 chars].trimmed(spaces) + "…"` (1.1.0 `snippet(_:around:)`).
fn palette_snippet(text: &str, s: usize, e: usize) -> String {
    let start = text[..s].char_indices().rev().nth(29).map(|(i, _)| i).unwrap_or(0);
    let end = text[e..].char_indices().nth(50).map(|(i, _)| e + i).unwrap_or(text.len());
    format!("…{}…", text[start..end].trim_matches(' '))
}

fn regex_snippet(d: &Doc, pattern: &str) -> (String, Vec<(usize, usize)>) {
    let Ok(re) = regex::RegexBuilder::new(pattern).case_insensitive(true).size_limit(1 << 20).build() else {
        return (String::new(), Vec::new());
    };
    let plain = d.plain();
    match re.find(plain) {
        Some(m) => doc::window(plain, m.start(), m.end(), 60, 140, &[(m.start(), m.end())]),
        None => (plain.chars().take(140).collect(), Vec::new()),
    }
}

const STOPWORDS: &[&str] = &[
    "и", "в", "во", "на", "с", "со", "по", "о", "об", "к", "у", "за", "из", "от", "до", "а", "но", "или", "что", "как", "это", "не",
    "the", "a", "an", "of", "in", "on", "at", "to", "for", "and", "or", "is", "are", "with", "about",
];

/// Stemmed, de-duplicated query terms (stopwords dropped unless the query has nothing else).
fn query_terms(q: &str) -> Vec<String> {
    let words = text::words(q);
    let content: Vec<&text::Word> = words.iter().filter(|w| !STOPWORDS.contains(&w.lower.as_str())).collect();
    let chosen: Vec<&text::Word> = if content.is_empty() { words.iter().collect() } else { content };
    let mut seen = HashSet::new();
    chosen.into_iter().map(|w| text::stem(&w.lower)).filter(|s| seen.insert(s.clone())).collect()
}

/// Link resolution over the indexed notes.
struct Resolver<'a> {
    st: &'a State,
    by_stem: HashMap<String, Vec<&'a RelPath>>,
}

impl<'a> Resolver<'a> {
    fn new(st: &'a State) -> Resolver<'a> {
        let mut by_stem: HashMap<String, Vec<&RelPath>> = HashMap::new();
        for p in &st.order {
            by_stem.entry(p.stem().to_lowercase()).or_default().push(p);
        }
        Resolver { st, by_stem }
    }

    fn exists(&self, s: &str) -> Option<RelPath> {
        let p = RelPath::new(s).ok()?;
        self.st.docs.contains_key(&p).then_some(p)
    }

    fn with_md(&self, s: &str) -> Option<RelPath> {
        self.exists(s).or_else(|| if s.to_lowercase().ends_with(".md") { None } else { self.exists(&format!("{s}.md")) })
    }

    fn resolve(&self, from: &RelPath, kind: LinkKind, target: &str) -> Option<RelPath> {
        let target = target.trim();
        match kind {
            LinkKind::Markdown => {
                let dir = from.parent().map(|p| p.as_str().to_string()).unwrap_or_default();
                if let Some(t) = target.strip_prefix('/') {
                    return self.with_md(t);
                }
                join_rel(&dir, target).and_then(|j| self.with_md(&j)).or_else(|| self.with_md(target))
            }
            LinkKind::Wiki => {
                if target.contains('/') {
                    return self.with_md(target.trim_start_matches('/'));
                }
                let name = target.strip_suffix(".md").unwrap_or(target).to_lowercase();
                let cands = self.by_stem.get(&name)?;
                let dir = from.parent();
                cands
                    .iter()
                    .min_by_key(|c| (c.parent() != dir, c.depth(), c.as_str().to_string()))
                    .map(|c| (*c).clone())
            }
        }
    }
}

/// `dir` + `target` with `.`/`..` segments applied; None when it escapes the root.
fn join_rel(dir: &str, target: &str) -> Option<String> {
    let mut parts: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

fn worker(weak: Weak<Inner>, rx: Receiver<()>) {
    while rx.recv().is_ok() {
        // Coalesce bursts (FSEvents batches arrive close together).
        std::thread::sleep(Duration::from_millis(30));
        while rx.try_recv().is_ok() {}
        let Some(inner) = weak.upgrade() else { return };
        inner.sync();
    }
}

impl Inner {
    fn mark_ready(&self, generation: u64) {
        self.synced_generation.store(generation, Ordering::Release);
        if generation > 0 && !self.ready.swap(true, Ordering::AcqRel) {
            let (lock, cv) = &self.ready_wait;
            let _g = lock.lock().expect("ready lock");
            cv.notify_all();
        }
    }

    fn sync(&self) {
        let snap = self.vault.snapshot();
        let notes: Vec<(RelPath, SystemTime, u64)> =
            snap.notes_under(snap.root).map(|n| (n.path.clone(), n.modified, n.size)).collect();
        let stale: Vec<(RelPath, SystemTime, u64)> = {
            let st = self.state.read().expect("state");
            notes
                .iter()
                .filter(|(p, m, s)| st.docs.get(p).is_none_or(|d| d.modified != *m || d.size != *s))
                .cloned()
                .collect()
        };
        let built = self.build_docs(&stale);
        let present: HashSet<&RelPath> = notes.iter().map(|(p, _, _)| p).collect();
        {
            let mut st = self.state.write().expect("state");
            st.docs.retain(|p, _| present.contains(p));
            for (p, d) in built {
                match d {
                    Some(d) => {
                        st.docs.insert(p, Arc::new(d));
                    }
                    None => {
                        st.docs.remove(&p);
                    }
                }
            }
            st.order = notes.iter().map(|(p, _, _)| p.clone()).collect();
            self.compact_if_needed(&mut st, COMPACT_GARBAGE);
        }
        self.mark_ready(snap.generation);
    }

    fn refresh(&self, paths: &[RelPath]) {
        let snap = self.vault.snapshot();
        let mut targets: Vec<RelPath> = Vec::new();
        for p in paths {
            if p.is_markdown() {
                targets.push(p.clone());
            } else {
                // A folder (moved/renamed/deleted): every indexed note under it + every note now there.
                let st = self.state.read().expect("state");
                targets.extend(st.docs.keys().filter(|k| k.starts_with(p)).cloned());
                if let Some(id) = snap.find(p) {
                    targets.extend(snap.notes_under(id).map(|n| n.path.clone()));
                }
            }
        }
        targets.sort();
        targets.dedup();
        let mut jobs = Vec::new();
        let mut removed = Vec::new();
        for p in targets {
            match self.vault.abs(&p).ok().and_then(|a| std::fs::metadata(&a).ok()).filter(|m| m.is_file()) {
                Some(m) => jobs.push((p, m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len())),
                None => removed.push(p),
            }
        }
        let built = self.build_docs(&jobs);
        let mut st = self.state.write().expect("state");
        for p in &removed {
            st.docs.remove(p);
            st.order.retain(|o| o != p);
        }
        for (p, d) in built {
            match d {
                Some(d) => {
                    if !st.docs.contains_key(&p) && !st.order.contains(&p) {
                        let pos = insertion_index(&st.order, &p);
                        st.order.insert(pos, p.clone());
                    }
                    st.docs.insert(p, Arc::new(d));
                }
                None => {
                    st.docs.remove(&p);
                    st.order.retain(|o| o != &p);
                }
            }
        }
        self.compact_if_needed(&mut st, COMPACT_GARBAGE);
    }

    /// The store new docs append to (created on first use; `None` when the temp file fails).
    fn store(&self) -> Option<Arc<store::Store>> {
        let mut cur = self.store.lock().expect("store");
        if cur.is_none() {
            *cur = store::Store::create();
        }
        cur.clone()
    }

    /// Copies every doc into a fresh blob file once replaced notes left more garbage than live
    /// data (and at least `min_garbage`); the old file goes when its last reader drops it.
    fn compact_if_needed(&self, st: &mut State, min_garbage: u64) {
        let mut cur = self.store.lock().expect("store");
        let Some(old) = cur.as_ref() else { return };
        let garbage = old.garbage();
        if garbage < min_garbage.max(1) || garbage < old.live() {
            return;
        }
        let Some(fresh) = store::Store::create() else { return };
        for d in st.docs.values_mut() {
            *d = Arc::new(d.moved_to(&fresh));
        }
        *cur = Some(fresh);
    }

    /// Reads + indexes notes in parallel. `None` = unreadable (gone, not UTF-8).
    fn build_docs(&self, jobs: &[(RelPath, SystemTime, u64)]) -> Vec<(RelPath, Option<Doc>)> {
        if jobs.is_empty() {
            return Vec::new();
        }
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8).min(jobs.len().div_ceil(32).max(1));
        let chunk = jobs.len().div_ceil(threads);
        let store = self.store();
        let store = store.as_ref();
        std::thread::scope(|s| {
            let handles: Vec<_> = jobs
                .chunks(chunk)
                .map(|part| {
                    s.spawn(move || {
                        part.iter()
                            .map(|(p, m, size)| {
                                let doc = self.vault.read(p).ok().map(|nt| Doc::build(p.clone(), &nt.text, *m, *size, store));
                                (p.clone(), doc)
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
        })
    }
}

/// Where a new note goes in tree order without a snapshot walk: after the last note of its folder
/// (or at the end).
fn insertion_index(order: &[RelPath], p: &RelPath) -> usize {
    let parent = p.parent();
    order.iter().rposition(|o| o.parent() == parent).map(|i| i + 1).unwrap_or(order.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TrashPolicy, VaultOptions};

    struct T {
        _tmp: tempfile::TempDir,
        vault: Vault,
    }

    fn vault(files: &[(&str, &str)]) -> T {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("v");
        for (p, text) in files {
            let f = root.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        }
        std::fs::create_dir_all(&root).unwrap();
        let trash = tmp.path().join("trash");
        let vault = Vault::open_with(&root, VaultOptions { watch: false, trash: TrashPolicy::Dir(trash) }).unwrap();
        assert!(vault.wait_ready(Duration::from_secs(10)));
        T { _tmp: tmp, vault }
    }

    fn rel(s: &str) -> RelPath {
        RelPath::new(s).unwrap()
    }

    fn titles(h: &[PaletteHit]) -> Vec<&str> {
        h.iter().map(|x| x.title.as_str()).collect()
    }

    // Ported SearchViewModelTests (1.1.0).
    #[test]
    fn palette_content_title_empty_and_none() {
        let t = vault(&[("a.md", "all about git and commits"), ("b.md", "cooking recipes"), ("Roadmap.md", "no keyword here")]);
        let idx = SearchIndex::build_blocking(&t.vault);
        let c = CancelToken::new();
        let r = idx.palette("git", &c);
        assert_eq!(titles(&r), ["a"]);
        assert_eq!(r[0].snippet, "…all about git and commits…");
        assert_eq!(r[0].folder, "/");
        assert_eq!(titles(&idx.palette("  ROADMAP ", &c)), ["Roadmap"]);
        assert_eq!(idx.palette("roadmap", &c)[0].snippet, "no keyword here");
        assert!(idx.palette("", &c).is_empty());
        assert!(idx.palette("   ", &c).is_empty());
        assert!(idx.palette("zzzzz", &c).is_empty());
    }

    #[test]
    fn palette_stops_at_twenty_and_snippet_window() {
        let files: Vec<(String, String)> = (0..30).map(|i| (format!("n{i:02}.md"), format!("{} needle {}", "x".repeat(40), "y".repeat(60)))).collect();
        let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let t = vault(&refs);
        let idx = SearchIndex::build_blocking(&t.vault);
        let r = idx.palette("needle", &CancelToken::new());
        assert_eq!(r.len(), PALETTE_LIMIT);
        // −30 / +50 characters around the match.
        assert_eq!(r[0].snippet, format!("…{} needle {}…", "x".repeat(29), "y".repeat(49)));
    }

    #[test]
    fn recents_stored_or_six_newest() {
        let files: Vec<(String, String)> = (0..10).map(|i| (format!("note{i}.md"), "text".to_string())).collect();
        let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let t = vault(&refs);
        let idx = SearchIndex::build_blocking(&t.vault);
        assert_eq!(idx.recents(&[]).len(), recents::MAX_RECENTS);
        let root = t.vault.root().to_path_buf();
        let stored = recents::push(&[], &root, &root.join("note3.md"));
        let stored = recents::push(&stored, &root, &root.join("gone.md"));
        assert_eq!(titles(&idx.recents(&stored)), ["note3"], "missing notes are skipped");
    }

    #[test]
    fn stemming_ru_en_and_ranking() {
        let t = vault(&[
            ("Work/Встреча с командой.md", "Обсудили бюджет."),
            ("Work/notes.md", "The weekly meeting went well. Встречу перенесли."),
            ("Other/x.md", "nothing related"),
        ]);
        let idx = SearchIndex::build_blocking(&t.vault);
        let c = CancelToken::new();
        let page = idx.search(&SearchQuery::new("встречи"), &c);
        let got: Vec<&str> = page.hits.iter().map(|h| h.path.as_str()).collect();
        assert_eq!(got, ["Work/Встреча с командой.md", "Work/notes.md"], "title match ranks first");
        let page = idx.search(&SearchQuery::new("meetings"), &c);
        assert_eq!(page.hits[0].path.as_str(), "Work/notes.md");
        let h = &page.hits[0];
        let (a, b) = h.highlights[0];
        assert_eq!(&h.snippet[a..b], "meeting");
        // AND, then partial fallback.
        assert_eq!(idx.search(&SearchQuery::new("бюджет встреча"), &c).total, 1);
        let p = idx.search(&SearchQuery::new("бюджет космос"), &c);
        assert!(p.partial_match && p.total == 1);
        // Filters.
        let mut q = SearchQuery::new("встреча");
        q.under = Some(rel("Other"));
        assert_eq!(idx.search(&q, &c).total, 0);
        let mut q = SearchQuery::new("бюдж[а-я]+");
        q.mode = SearchMode::Regex;
        assert_eq!(idx.search(&q, &c).total, 1);
        q.text = "(".into();
        assert!(idx.search(&q, &c).error.is_some());
        let mut q = SearchQuery::new("встреча");
        q.mode = SearchMode::Title;
        assert_eq!(idx.search(&q, &c).total, 1);
    }

    #[test]
    fn find_by_date_sources_and_ranges() {
        let t = vault(&[
            ("M/2026-12-11 — планёрка.md", "x"),
            ("M/11.12.2026/standup.md", "x"),
            ("M/fm.md", "---\ndate: 2026-11-05\n---\nx"),
            ("M/plain.md", "x"),
        ]);
        let idx = SearchIndex::build_blocking(&t.vault);
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-12T10:00:00+03:00").unwrap();
        let hits = idx.find_by_date(DateRange::parse("вчера", now).unwrap(), Some(&rel("M")));
        let got: Vec<(&str, DateSource)> = hits.iter().map(|h| (h.path.as_str(), h.source)).collect();
        assert_eq!(got, [("M/11.12.2026/standup.md", DateSource::Filename), ("M/2026-12-11 — планёрка.md", DateSource::Filename)]);
        let nov = idx.find_by_date(DateRange::parse("за ноябрь", now).unwrap(), None);
        assert_eq!(nov.len(), 1);
        assert_eq!(nov[0].source, DateSource::Frontmatter);
        // mtime: the plain note was written today.
        let today = idx.find_by_date(DateRange::day(chrono::Local::now().date_naive(), *chrono::Local::now().offset()), None);
        assert!(today.iter().any(|h| h.path.as_str() == "M/plain.md" && h.source == DateSource::Modified));
    }

    #[test]
    fn tags_links_and_refresh() {
        let t = vault(&[
            ("a.md", "---\ntags: [Work]\n---\nSee [[b]] and [c](sub/c.md) and [web](https://x.y) #idea"),
            ("b.md", "#idea back to [a](a.md)"),
            ("sub/c.md", "[[missing]]"),
        ]);
        let idx = SearchIndex::build_blocking(&t.vault);
        assert_eq!(idx.tags(None), [("idea".to_string(), 2), ("work".to_string(), 1)]);
        assert_eq!(idx.notes_with_tag("#WORK"), [rel("a.md")]);
        let l = idx.links(&rel("a.md"));
        let out: Vec<Option<&str>> = l.outgoing.iter().map(|o| o.path.as_ref().map(|p| p.as_str())).collect();
        assert_eq!(out, [Some("b.md"), Some("sub/c.md")]);
        assert_eq!(l.incoming.iter().map(|i| i.from.as_str()).collect::<Vec<_>>(), ["b.md"]);
        assert_eq!(idx.links(&rel("sub/c.md")).outgoing[0].path, None);
        // A write is visible after refresh; a removed note disappears.
        let p = rel("b.md");
        let cur = t.vault.read(&p).unwrap();
        t.vault.write_atomic(&p, "now about zeppelins", Some(&cur.etag)).unwrap();
        idx.refresh(std::slice::from_ref(&p));
        assert_eq!(idx.search(&SearchQuery::new("zeppelin"), &CancelToken::new()).total, 1);
        t.vault.trash_items(std::slice::from_ref(&p)).unwrap();
        idx.refresh(&[p]);
        assert_eq!(idx.search(&SearchQuery::new("zeppelin"), &CancelToken::new()).total, 0);
        assert_eq!(idx.len(), 2);
    }

    #[test]
    fn worker_follows_vault_events() {
        let t = vault(&[("a.md", "alpha")]);
        let idx = SearchIndex::new(&t.vault);
        assert!(idx.wait_ready(Duration::from_secs(10)));
        t.vault.write_new(&rel("b.md"), "brand new quokka").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while idx.search(&SearchQuery::new("quokka"), &CancelToken::new()).total == 0 {
            assert!(Instant::now() < deadline, "index did not pick up the own write via TreeChanged");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn rewrites_leave_garbage_that_compaction_drops() {
        let long = |w: &str| format!("{w} {}", "filler words of a long draft ".repeat(20));
        let first = long("walruses");
        let t = vault(&[("a.md", first.as_str()), ("b.md", "Short Note")]);
        let idx = SearchIndex::build_blocking(&t.vault);
        let p = rel("a.md");
        for text in [long("narwhals"), "third version about Octopuses".to_string()] {
            let cur = t.vault.read(&p).unwrap();
            t.vault.write_atomic(&p, &text, Some(&cur.etag)).unwrap();
            idx.refresh(std::slice::from_ref(&p));
        }
        let old = idx.inner.store.lock().unwrap().clone().expect("store");
        assert!(old.garbage() > old.live(), "two replaced versions of a.md outweigh the live notes");
        idx.inner.compact_if_needed(&mut idx.inner.state.write().unwrap(), 0);
        let fresh = idx.inner.store.lock().unwrap().clone().expect("store");
        assert!(!Arc::ptr_eq(&old, &fresh));
        assert_eq!((fresh.garbage(), old.live()), (0, 0), "every doc moved to the new file");
        let c = CancelToken::new();
        assert_eq!(titles(&idx.palette("octopus", &c)), ["a"]);
        assert_eq!(idx.palette("octopus", &c)[0].snippet, "…third version about Octopuses…");
        assert_eq!(idx.search(&SearchQuery::new("narwhals"), &c).total, 0);
        assert_eq!(idx.search(&SearchQuery::new("octopuses"), &c).total, 1);
        assert_eq!(titles(&idx.palette("short note", &c)), ["b"]);
    }
}
