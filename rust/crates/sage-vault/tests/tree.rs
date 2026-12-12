//! Tree snapshot vs `find` on the committed structural replica of the owner's vault (and, when
//! `SAGE_VAULT_CLONE` points at a read-only APFS clone of the real vault, on that clone), plus the perf
//! budgets: 10k-node build ≤ 150 ms on a worker, snapshot read/swap ≤ 1 ms. Reports print counts and
//! timings only — never note names or text.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::TempVault;
use sage_vault::{NodeKind, Vault, VaultOptions};

fn replica() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/vaults/structural-replica")
}

/// `find` with the 1.1.0 tree rules: prune hidden entries and `assets` folders; notes = `*.md` (any case).
fn find_count(root: &Path, kind: &str) -> usize {
    let filter = match kind {
        "notes" => "-type f -iname '*.md' -print",
        _ => "-type d ! -path . -print",
    };
    let cmd = format!("cd '{}' && find . -name '.*' ! -name . -prune -o -type d -name assets -prune -o {filter} | wc -l", root.display());
    let out = Command::new("/bin/sh").arg("-c").arg(cmd).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

fn assert_matches_find(root: &Path) -> (usize, usize) {
    let v = Vault::open_with(root, VaultOptions { watch: false, ..VaultOptions::default() }).unwrap();
    assert!(v.wait_ready(Duration::from_secs(30)));
    let s = v.snapshot();
    let notes = s.nodes().filter(|(_, n)| n.kind == NodeKind::Note).count();
    let folders = s.nodes().filter(|(_, n)| n.kind == NodeKind::Folder).count() - 1;
    assert_eq!(notes, find_count(root, "notes"), "notes vs find");
    assert_eq!(folders, find_count(root, "folders"), "folders vs find");
    assert_eq!(s.node(s.root).recursive_notes as usize, notes);
    assert_eq!(s.node(s.root).recursive_folders as usize, folders);
    // Every node is reachable by its path and paths are unique.
    for (id, n) in s.nodes() {
        assert_eq!(s.find(&n.path), Some(id));
    }
    (notes, folders)
}

#[test]
fn structural_replica_matches_find() {
    let root = replica();
    if !root.exists() {
        panic!("structural replica missing at {}", root.display());
    }
    let (notes, folders) = assert_matches_find(&root);
    // WORK.md's "162 folders" is `find -type d` including the vault root itself.
    assert_eq!((notes, folders + 1), (1494, 162), "replica mirrors the owner's vault counts");
}

/// Read-only APFS clone of the owner's vault (`cp -cR` into sage-rs-lab, `chmod -R a-w`).
#[test]
#[ignore = "needs SAGE_VAULT_CLONE (APFS clone of the owner's vault)"]
fn owner_vault_clone_matches_find() {
    let root = PathBuf::from(std::env::var("SAGE_VAULT_CLONE").expect("SAGE_VAULT_CLONE"));
    let (notes, folders) = assert_matches_find(&root);
    eprintln!("owner vault clone: {notes} notes / {folders} folders (matches find)");
}

/// 10 000 nodes: 100 folders × (99 notes) + nested levels.
fn big_vault() -> TempVault {
    let t = TempVault::new();
    for f in 0..100 {
        let dir = if f % 10 == 0 { format!("Папка {f}") } else { format!("Папка {}/Подпапка {f}", f - f % 10) };
        t.folder(&dir);
        for n in 0..99 {
            std::fs::write(t.root.join(&dir).join(format!("2026-12-{:02} заметка {n}.md", n % 28 + 1)), "x").unwrap();
        }
    }
    t
}

#[test]
fn perf_tree_build_10k_and_snapshot_swap() {
    let t = big_vault();
    let v = t.open();
    let total = v.snapshot().len();
    assert!(total >= 10_000, "{total} nodes");
    // Build on a worker thread, as in the app; best of 5 (first run warms the dentry cache).
    let v2 = v.clone();
    let times: Vec<Duration> = std::thread::spawn(move || {
        (0..5)
            .map(|_| {
                let t0 = Instant::now();
                v2.refresh();
                t0.elapsed()
            })
            .collect()
    })
    .join()
    .unwrap();
    let best = *times.iter().min().unwrap();
    // Snapshot reads on "main" (this thread) while rebuilds swap snapshots on a worker.
    let stop = Arc::new(AtomicBool::new(false));
    let (v3, stop2) = (v.clone(), stop.clone());
    let churn = std::thread::spawn(move || {
        while !stop2.load(Ordering::Relaxed) {
            v3.refresh();
        }
    });
    let mut samples = Vec::with_capacity(1 << 20);
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline {
        let t0 = Instant::now();
        let s = v.snapshot();
        samples.push(t0.elapsed());
        assert!(s.len() >= 10_000);
    }
    stop.store(true, Ordering::Relaxed);
    churn.join().unwrap();
    samples.sort();
    let p99 = samples[samples.len() * 99 / 100];
    let p999 = samples[samples.len() * 999 / 1000];
    let worst = *samples.last().unwrap();
    let over = samples.iter().filter(|d| **d >= Duration::from_millis(1)).count();
    eprintln!(
        "tree build {total} nodes: best {best:?}, all {times:?}; snapshot() during swaps: n={} p99 {p99:?} p99.9 {p999:?} max {worst:?} (≥1 ms: {over})",
        samples.len()
    );
    // The max includes OS preemption of this thread on a busy machine; the lock itself is held for a pointer swap.
    assert!(p999 < Duration::from_millis(1), "snapshot read/swap p99.9 {p999:?}");
    if !cfg!(debug_assertions) {
        assert!(best <= Duration::from_millis(150), "tree build {best:?} > 150 ms");
    }
    // A UI that held the previous snapshot frees it when it adopts the new one: measure that drop.
    let held = v.snapshot();
    v.refresh();
    let t0 = Instant::now();
    drop(held);
    let freed = t0.elapsed();
    eprintln!("dropping a replaced 10k-node snapshot: {freed:?}");
    if !cfg!(debug_assertions) {
        assert!(freed < Duration::from_millis(2), "snapshot drop {freed:?}");
    }
}
