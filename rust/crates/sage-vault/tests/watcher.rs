//! Live watcher (FSEvents, latency 0.5 s): external changes arrive within 1 s; Sage's own writes are
//! never reported as external; a vanished root is reported once. External writers are separate
//! processes (`/bin/sh`), as Finder/git/sync clients are.

mod common;

use std::process::Command;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{TempVault, rp};
use sage_vault::{RelPath, VaultEvent};

fn sh(cmd: &str) {
    assert!(Command::new("/bin/sh").arg("-c").arg(cmd).status().unwrap().success(), "{cmd}");
}

fn wait_for(rx: &mpsc::Receiver<VaultEvent>, timeout: Duration, pred: impl Fn(&VaultEvent) -> bool) -> Option<Duration> {
    let t0 = Instant::now();
    while t0.elapsed() < timeout {
        if let Ok(e) = rx.recv_timeout(Duration::from_millis(20))
            && pred(&e)
        {
            return Some(t0.elapsed());
        }
    }
    None
}

#[test]
fn external_change_reported_within_one_second() {
    let t = TempVault::new();
    t.write("Work/U/Meetings/2026-12-01.md", "v1");
    let v = t.open_with(true);
    let (tx, rx) = mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _sub = v.subscribe(Arc::new(move |e| {
        let _ = tx.lock().unwrap().send(e.clone());
    }));
    std::thread::sleep(Duration::from_millis(300));
    let r = t.root.display();

    let t0 = Instant::now();
    sh(&format!("echo v2 >> '{r}/Work/U/Meetings/2026-12-01.md'"));
    let p = rp("Work/U/Meetings/2026-12-01.md");
    let note = wait_for(&rx, Duration::from_secs(3), |e| *e == VaultEvent::NoteChangedOnDisk(p.clone()));
    let lat = t0.elapsed();
    assert!(note.is_some(), "no NoteChangedOnDisk");
    assert!(lat < Duration::from_secs(1), "external change took {lat:?}");
    eprintln!("external change → NoteChangedOnDisk in {lat:?}");

    // New nested folder + note from outside → snapshot rebuilt with it.
    let t1 = Instant::now();
    sh(&format!("mkdir -p '{r}/Work/W/Meetings' && echo x > '{r}/Work/W/Meetings/2026-12-01.md'"));
    let q = rp("Work/W/Meetings/2026-12-01.md");
    let tree = wait_for(&rx, Duration::from_secs(3), |e| matches!(e, VaultEvent::TreeChanged { .. }) && v.snapshot().find(&q).is_some());
    assert!(tree.is_some(), "tree did not pick up the external note");
    assert!(t1.elapsed() < Duration::from_secs(1), "external create took {:?}", t1.elapsed());
    let s = v.snapshot();
    assert_eq!(s.node(s.find(&rp("Work")).unwrap()).recursive_notes, 2);

    // External delete.
    sh(&format!("rm '{r}/Work/W/Meetings/2026-12-01.md'"));
    assert!(wait_for(&rx, Duration::from_secs(3), |e| *e == VaultEvent::NoteChangedOnDisk(q.clone())).is_some());
}

#[test]
fn own_writes_not_reported_as_external() {
    let t = TempVault::new();
    t.write("a.md", "a");
    let v = t.open_with(true);
    let (tx, rx) = mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _sub = v.subscribe(Arc::new(move |e| {
        let _ = tx.lock().unwrap().send(e.clone());
    }));
    std::thread::sleep(Duration::from_millis(300));
    let a = rp("a.md");
    let etag = v.read(&a).unwrap().etag;
    v.write_atomic(&a, "edited by Sage", Some(&etag)).unwrap();
    let n = v.create_note(&RelPath::root(), "Новая").unwrap();
    v.write_atomic(&n, "text", None).unwrap();
    let f = v.create_folder(&RelPath::root(), "Папка").unwrap();
    let moved = v.move_to(&n, &f).unwrap();
    v.rename(&moved, "Renamed").unwrap();
    v.trash(std::slice::from_ref(&a)).unwrap();
    let external = wait_for(&rx, Duration::from_millis(1800), |e| matches!(e, VaultEvent::NoteChangedOnDisk(_)));
    assert!(external.is_none(), "own write reported as external");
}

#[test]
fn root_missing_reported_once() {
    let t = TempVault::new();
    t.write("a.md", "a");
    let v = t.open_with(true);
    let (tx, rx) = mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _sub = v.subscribe(Arc::new(move |e| {
        let _ = tx.lock().unwrap().send(e.clone());
    }));
    std::thread::sleep(Duration::from_millis(300));
    let moved = t.root.with_extension("moved");
    sh(&format!("mv '{}' '{}'", t.root.display(), moved.display()));
    let got = wait_for(&rx, Duration::from_secs(4), |e| *e == VaultEvent::RootMissing);
    sh(&format!("mv '{}' '{}'", moved.display(), t.root.display()));
    assert!(got.is_some(), "RootMissing not reported");
    assert!(v.snapshot().is_empty(), "stale tree kept after the root vanished");
    assert!(wait_for(&rx, Duration::from_millis(800), |e| *e == VaultEvent::RootMissing).is_none(), "reported twice");
    // Back again: a refresh restores the tree.
    assert!(v.refresh().find(&rp("a.md")).is_some());
}
