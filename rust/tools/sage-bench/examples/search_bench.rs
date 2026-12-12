//! search_bench — vault open, tree snapshot, search index build and query latencies against
//! specs/05 §5.8 (5k notes / 50 MB → index build ≤ 1.5 s in the background, query ≤ 30 ms) and
//! specs/06 §12 (@-popover results ≤ 30 ms after a keystroke).
//!
//!   cargo run --release -p sage-bench --example search_bench -- --vault <dir>
//!   cargo run --release -p sage-bench --example search_bench -- --synthetic 5000
//!
//! `--vault` reads a vault in place (watcher off, nothing written): the dev-import snapshot clone
//! of the owner's vault (`$SAGE_LAB/SageQA/snapshot.noindex/Vault/<name>`) or a fixture.
//! `--synthetic N` generates N notes (~10 KB each, nested folders, date-named notes, tags, links)
//! in a temp dir. Queries are derived from the vault's own titles/words and never printed.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{FixedOffset, Local, NaiveDate};
use kit_platform::http::CancelToken;
use sage_bench::{Report, Rng, percentile, time_ms};
use sage_vault::search::{DateRange, SearchIndex, SearchMode, SearchQuery};
use sage_vault::{TrashPolicy, Vault, VaultOptions};

const QUERY_MS: f64 = 30.0;
const INDEX_BUILD_MS: f64 = 1500.0;
const ROUNDS: usize = 60;

const WORDS: &[&str] = &[
    "встреча", "проект", "задача", "решение", "команда", "релиз", "заметка", "идея", "план", "отчёт", "клиент", "бюджет",
    "meeting", "project", "task", "decision", "team", "release", "note", "idea", "plan", "report", "client", "budget",
    "архитектура", "поиск", "агент", "модель", "sync", "vault", "editor", "design", "review", "roadmap",
];

fn synthetic(dir: &Path, n: usize) -> u64 {
    let mut rng = Rng::new(42);
    let mut bytes = 0u64;
    for i in 0..n {
        let folder = dir.join(format!("Area {}", i % 12)).join(format!("Topic {}", (i / 12) % 40)).join(format!("Sub {}", i % 3));
        std::fs::create_dir_all(&folder).expect("mkdir");
        // Unique names (the index suffix): date-named notes still parse as dates by their prefix.
        let name = if i % 7 == 0 { format!("2026-{:02}-{:02} {i}", 1 + i % 12, 1 + i % 28) } else { format!("{} {} {i}", WORDS[rng.below(WORDS.len())], WORDS[rng.below(WORDS.len())]) };
        let mut text = format!("---\ntags: [t{}]\n---\n# {name}\n\n", i % 30);
        while text.len() < 10_000 {
            for _ in 0..12 {
                text.push_str(WORDS[rng.below(WORDS.len())]);
                text.push(' ');
            }
            text.push_str(&format!("[[{} {}]] #tag{}\n", WORDS[rng.below(WORDS.len())], rng.below(n), rng.below(50)));
        }
        bytes += text.len() as u64;
        std::fs::write(folder.join(format!("{name}.md")), text).expect("write");
    }
    bytes
}

fn md_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "md") {
                out.push(p);
            }
        }
    }
    out
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut vault_dir, mut synth) = (None, None);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--vault" => vault_dir = args.next().map(PathBuf::from),
            "--synthetic" => synth = args.next().and_then(|n| n.parse::<usize>().ok()),
            _ => {
                eprintln!("usage: search_bench (--vault <dir> | --synthetic <notes>)");
                std::process::exit(2);
            }
        }
    }
    let _tmp;
    let root = match (vault_dir, synth) {
        (Some(v), None) => v,
        (None, Some(n)) => {
            _tmp = tempfile::tempdir().expect("tempdir");
            let (bytes, ms) = time_ms(|| synthetic(_tmp.path(), n));
            eprintln!("synthetic vault: {n} notes, {:.1} MB in {ms:.0} ms", bytes as f64 / 1e6);
            _tmp.path().to_path_buf()
        }
        _ => {
            eprintln!("usage: search_bench (--vault <dir> | --synthetic <notes>)");
            std::process::exit(2);
        }
    };
    let files = md_files(&root);
    let bytes: u64 = files.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
    let mut r = Report::new("search_bench");
    r.metric("notes", files.len() as f64, "count", None);
    r.metric("notes_mb", bytes as f64 / 1e6, "MB", None);

    let (vault, open_ms) = time_ms(|| Vault::open_with(&root, VaultOptions { watch: false, trash: TrashPolicy::default() }).expect("open vault"));
    r.metric("vault_open_ms", open_ms, "ms", None);
    let t = Instant::now();
    let mut snap = vault.snapshot();
    while snap.node(snap.root).recursive_notes == 0 && !files.is_empty() && t.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(1));
        snap = vault.snapshot();
    }
    r.metric("tree_ready_ms", open_ms + t.elapsed().as_secs_f64() * 1000.0, "ms", None);
    r.metric("tree_nodes", snap.subtree(snap.root).count() as f64, "count", None);

    let before = kit_platform::memory::footprint();
    let (index, build_ms) = time_ms(|| SearchIndex::build_blocking(&vault));
    r.metric("index_build_ms", build_ms, "ms", Some(INDEX_BUILD_MS));
    r.metric("index_docs", index.len() as f64, "count", None);
    // What the index adds to the process footprint (live index + the build's freed buffers, which
    // macOS 26 xzone malloc keeps until memory pressure — run with MallocSpaceEfficient=1 for the
    // live part alone).
    r.metric("index_footprint_mb", (kit_platform::memory::footprint() as f64 - before as f64) / (1 << 20) as f64, "MB", None);

    // Queries from the vault itself: title prefixes (palette) and body words (full-text).
    let mut rng = Rng::new(7);
    let titles: Vec<String> = files.iter().filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned())).collect();
    let pick_title = |rng: &mut Rng| -> String {
        if titles.is_empty() {
            return "a".into();
        }
        let t = &titles[rng.below(titles.len())];
        t.chars().take(3 + rng.below(4)).collect()
    };
    let mut body_words: Vec<String> = Vec::new();
    for p in files.iter().take(200) {
        if let Ok(text) = std::fs::read_to_string(p) {
            body_words.extend(text.split_whitespace().filter(|w| w.chars().count() >= 5 && w.chars().all(char::is_alphabetic)).take(5).map(str::to_lowercase));
        }
    }
    if body_words.is_empty() {
        body_words.push("note".into());
    }
    let cancel = CancelToken::new();
    let mut palette = Vec::new();
    let mut fts = Vec::new();
    let mut title = Vec::new();
    let mut regex = Vec::new();
    let mut dates = Vec::new();
    let offset = FixedOffset::east_opt(Local::now().offset().local_minus_utc()).expect("offset");
    for i in 0..ROUNDS {
        let q = pick_title(&mut rng);
        palette.push(time_ms(|| index.palette(&q, &cancel)).1);
        let w = &body_words[rng.below(body_words.len())];
        let w2 = &body_words[rng.below(body_words.len())];
        fts.push(time_ms(|| index.search(&SearchQuery::new(format!("{w} {w2}")), &cancel)).1);
        let mut tq = SearchQuery::new(pick_title(&mut rng));
        tq.mode = SearchMode::Title;
        title.push(time_ms(|| index.search(&tq, &cancel)).1);
        let mut rq = SearchQuery::new(format!("{w}.{{0,40}}{}", w2.chars().next().unwrap_or('a')));
        rq.mode = SearchMode::Regex;
        regex.push(time_ms(|| index.search(&rq, &cancel)).1);
        let month = 1 + (i % 12) as u32;
        let from = NaiveDate::from_ymd_opt(2025 + (i % 2) as i32, month, 1).expect("date");
        let to = from + chrono::Days::new(30);
        dates.push(time_ms(|| index.find_by_date(DateRange::new(from, to, offset), None)).1);
    }
    for (name, v, budget) in [
        ("palette_query", &palette, Some(QUERY_MS)),
        ("search_fts", &fts, Some(QUERY_MS)),
        ("search_title", &title, Some(QUERY_MS)),
        ("search_regex", &regex, None),
        ("find_by_date", &dates, Some(QUERY_MS)),
    ] {
        r.metric(&format!("{name}_ms_p50"), percentile(v, 50.0), "ms", None);
        r.metric(&format!("{name}_ms_p95"), percentile(v, 95.0), "ms", budget);
    }
    r.finish()
}
