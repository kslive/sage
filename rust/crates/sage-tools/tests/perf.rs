//! Perf budgets on the replica (WORK.md W05): any read tool ≤ 20 ms p95, workspace_block ≤ 5 ms;
//! W04: index build, query p95. Asserted in release builds only (debug numbers are printed):
//! `cargo test -p sage-tools --release --test perf -- --nocapture`.

mod common;

use std::time::{Duration, Instant};

use common::*;
use sage_tools::{CLOUD_BUDGET, SMALL_BUDGET};
use sage_vault::search::SearchIndex;
use serde_json::json;

fn p95(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[(v.len() * 95 / 100).min(v.len() - 1)]
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

#[test]
fn read_tools_and_workspace_block_budgets() {
    let env = Env::replica();
    let t = Instant::now();
    let rebuilt = SearchIndex::build_blocking(&env.vault);
    let build = t.elapsed();
    assert_eq!(rebuilt.len(), 1494);
    let s = env.server("Work/W");
    let calls: Vec<(&str, serde_json::Value)> = vec![
        ("get_context", json!({})),
        ("list", json!({"path": "Work/W/Meetings"})),
        ("list", json!({"path": "/", "recursive": true, "limit": 200})),
        ("tree", json!({"path": "Work", "max_depth": 3})),
        ("read", json!({"path": "Work/W/Technostream/Комитет.md"})),
        ("search", json!({"query": "Атлас безопасность"})),
        ("search", json!({"query": "встречи метрики", "path": "Work"})),
        ("search", json!({"query": "Orion", "mode": "title"})),
        ("search", json!({"query": "П-00[0-9]+", "mode": "regex"})),
        ("find_by_date", json!({"date": "вчера", "path": "Work/W/Meetings"})),
        ("find_by_date", json!({"date": "за ноябрь"})),
        ("links", json!({"path": "Work/W/Technostream/Комитет.md"})),
        ("tags", json!({})),
        ("frontmatter", json!({"path": "Lessons/Грейды.md"})),
    ];
    let mut report = Vec::new();
    let mut worst = Duration::ZERO;
    for (name, args) in &calls {
        let mut times = Vec::new();
        for i in 0..40 {
            // Distinct ids/args defeat the repeat cache: a fresh server per sample.
            let s = if i % 2 == 0 { env.server("Work/W") } else { env.server("") };
            let t = Instant::now();
            let r = call(&s, name, args.clone());
            times.push(t.elapsed());
            assert!(!r.outcome.is_failed(), "{name} {args}: {:?}", r.outcome);
        }
        let p = p95(times);
        worst = worst.max(p);
        report.push(format!("{name} {args}: p95 {:.2} ms", ms(p)));
    }
    let mut ws = Vec::new();
    for budget in [SMALL_BUDGET, CLOUD_BUDGET] {
        for _ in 0..40 {
            let t = Instant::now();
            let _ = s.workspace_block(budget);
            ws.push(t.elapsed());
        }
    }
    let ws_p95 = p95(ws);
    println!("index build (1494 notes): {:.1} ms", ms(build));
    for r in &report {
        println!("{r}");
    }
    println!("workspace_block p95: {:.2} ms; worst read tool p95: {:.2} ms", ms(ws_p95), ms(worst));
    if !cfg!(debug_assertions) {
        assert!(worst <= Duration::from_millis(20), "read tool p95 {:.2} ms > 20 ms", ms(worst));
        assert!(ws_p95 <= Duration::from_millis(5), "workspace_block p95 {:.2} ms > 5 ms", ms(ws_p95));
        assert!(build <= Duration::from_millis(1500), "index build {:.1} ms", ms(build));
    }
}

/// W04 budget: a 5k-note / ~50 MB synthetic vault → index build ≤ 1.5 s (background worker),
/// tool query ≤ 30 ms p95, palette query ≤ 30 ms p95.
#[test]
fn search_index_5k_notes_50mb() {
    const WORDS: &[&str] = &[
        "встреча", "встречи", "бюджет", "релиз", "метрики", "команда", "план", "задачи", "meeting", "budget", "release", "roadmap",
        "security", "ревью", "архитектура", "платформа", "данные", "отчёт", "квартал", "цели", "risk", "status", "ideas", "sync",
    ];
    let mut files: Vec<(String, String)> = Vec::new();
    let mut seed: u64 = 42;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize
    };
    for i in 0..5000 {
        let mut text = format!("---\ntags: [t{}]\ndate: 2026-{:02}-{:02}\n---\n# Заметка {i}\n\n", i % 40, 1 + i % 12, 1 + i % 28);
        while text.len() < 10_000 {
            for _ in 0..12 {
                text.push_str(WORDS[next() % WORDS.len()]);
                text.push(' ');
            }
            text.push_str(&format!("[[Note {}]] #tag{}\n", next() % 5000, next() % 50));
        }
        files.push((format!("F{}/S{}/Note {i}.md", i % 20, i % 7), text));
    }
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    let env = Env::with_files(&refs);
    let total: usize = files.iter().map(|f| f.1.len()).sum();
    let t = Instant::now();
    let index = SearchIndex::build_blocking(&env.vault);
    let build = t.elapsed();
    assert_eq!(index.len(), 5000);
    let cancel = kit_platform::http::CancelToken::new();
    let mut q_times = Vec::new();
    let mut p_times = Vec::new();
    for q in ["бюджет релиз", "встречи", "meeting roadmap", "архитектура платформа данные", "Заметка 4242", "security"] {
        for _ in 0..10 {
            let mut sq = sage_vault::search::SearchQuery::new(q);
            sq.limit = 10;
            let t = Instant::now();
            let page = index.search(&sq, &cancel);
            q_times.push(t.elapsed());
            assert!(page.total > 0, "{q}");
            let t = Instant::now();
            let _ = index.palette(q, &cancel);
            p_times.push(t.elapsed());
        }
    }
    let (q95, p95_) = (p95(q_times), p95(p_times));
    println!("5k notes / {:.1} MB: build {:.0} ms, search p95 {:.2} ms, palette p95 {:.2} ms", total as f64 / 1e6, ms(build), ms(q95), ms(p95_));
    if !cfg!(debug_assertions) {
        assert!(build <= Duration::from_millis(1500), "build {:.0} ms", ms(build));
        assert!(q95 <= Duration::from_millis(30), "search p95 {:.2} ms", ms(q95));
        assert!(p95_ <= Duration::from_millis(30), "palette p95 {:.2} ms", ms(p95_));
    }
}

/// The same budgets on an APFS clone of a real vault (WORK.md W05: "owner-vault clone"). Read-only:
/// no tool writes; prints numbers only (never paths or note text).
/// `SAGE_TOOLS_VAULT_CLONE=<clone> cargo test -p sage-tools --release --test perf -- --ignored --nocapture`
#[test]
#[ignore = "needs SAGE_TOOLS_VAULT_CLONE (an APFS clone of a real vault)"]
fn vault_clone_budgets() {
    let root = std::path::PathBuf::from(std::env::var("SAGE_TOOLS_VAULT_CLONE").expect("SAGE_TOOLS_VAULT_CLONE"));
    let t = Instant::now();
    let env = Env::at(&root);
    let open_and_index = t.elapsed();
    let snap = env.vault.snapshot();
    let folders: Vec<String> =
        snap.nodes().filter(|(_, n)| n.is_folder()).map(|(_, n)| n.path.to_string()).collect();
    let notes: Vec<String> = snap.notes_under(snap.root).map(|n| n.path.to_string()).collect();
    let (mut max_small, mut max_cloud, mut cut_markers) = (0usize, 0usize, 0usize);
    let mut ws = Vec::new();
    let mut tool = Vec::new();
    for f in &folders {
        let s = env.server(f);
        let t = Instant::now();
        let small = s.workspace_block(SMALL_BUDGET);
        ws.push(t.elapsed());
        let cloud = s.workspace_block(CLOUD_BUDGET);
        max_small = max_small.max(sage_tools::estimate_tokens(&small));
        max_cloud = max_cloud.max(sage_tools::estimate_tokens(&cloud));
        cut_markers += usize::from(small.contains("more (use list"));
        let t = Instant::now();
        let d = data(&s, "list", json!({}));
        tool.push(t.elapsed());
        let node = snap.node(snap.find(&rel(f)).unwrap());
        assert_eq!(d["direct_notes"], node.direct_notes);
        assert_eq!(d["direct_folders"], node.direct_folders);
    }
    let s = env.server("");
    for (i, p) in notes.iter().enumerate() {
        let t = Instant::now();
        let r = call(&s, "read", json!({"path": p, "limit_lines": 200}));
        tool.push(t.elapsed());
        assert!(!r.outcome.is_failed(), "a note was not readable by its path (#{i})");
    }
    for q in ["встреча", "план", "meeting", "задачи команда", "отчёт"] {
        let t = Instant::now();
        let _ = call(&env.server(""), "search", json!({"query": q}));
        tool.push(t.elapsed());
    }
    for d in ["вчера", "на прошлой неделе", "за ноябрь", "last 7 days"] {
        let t = Instant::now();
        let _ = call(&env.server(""), "find_by_date", json!({"date": d}));
        tool.push(t.elapsed());
    }
    let (ws95, tool95) = (p95(ws), p95(tool));
    println!(
        "clone: {} notes, {} folders; open+index {:.0} ms; workspace_block p95 {:.2} ms, max tokens small {max_small}/{SMALL_BUDGET} cloud {max_cloud}/{CLOUD_BUDGET}, cut markers in {cut_markers} folders; read tools p95 {:.2} ms",
        notes.len(),
        folders.len(),
        ms(open_and_index),
        ms(ws95),
        ms(tool95)
    );
    assert!(max_small <= SMALL_BUDGET && max_cloud <= CLOUD_BUDGET);
    if !cfg!(debug_assertions) {
        assert!(ws95 <= Duration::from_millis(5));
        assert!(tool95 <= Duration::from_millis(20));
    }
}
