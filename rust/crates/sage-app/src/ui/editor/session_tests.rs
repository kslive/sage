//! `EditorViewModelTests.swift` (save/switch/epoch races, rename-under-edit, git-sync deferral) on a
//! real `Vault` in a temp dir, with the deterministic [`ManualSched`] standing in for the worker,
//! the main queue and the timers. Plus 2.0 ordering / rapid-switch stress tests.

use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use sage_vault::{RelPath, Vault, VaultOptions};

use super::io::{FlushOutcome, ManualSched, NoteStore};
use super::session::{EditorSession, SessionEvent};

struct Fx {
    _dir: tempfile::TempDir,
    root: PathBuf,
    sched: Rc<ManualSched>,
    s: Rc<EditorSession>,
    events: Rc<std::cell::RefCell<Vec<SessionEvent>>>,
}

fn rel(p: &str) -> RelPath {
    RelPath::new(p).unwrap()
}

impl Fx {
    fn new(files: &[(&str, &str)]) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        for (p, t) in files {
            let path = dir.path().join(p);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, t).unwrap();
        }
        let vault = Vault::open_with(dir.path(), VaultOptions { watch: false, ..Default::default() }).unwrap();
        let root = vault.root().to_path_buf();
        let sched = ManualSched::new();
        let s = EditorSession::new(Arc::new(vault), sched.clone());
        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let ev = events.clone();
        s.set_listener(Rc::new(move |e| ev.borrow_mut().push(e)));
        Fx { _dir: dir, root, sched, s, events }
    }

    fn open(&self, p: &str) {
        self.s.switch_to(Some(rel(p)));
        self.sched.settle();
    }

    fn disk(&self, p: &str) -> String {
        fs::read_to_string(self.root.join(p)).unwrap()
    }

    fn path(&self, p: &str) -> PathBuf {
        self.root.join(p)
    }

    fn text(&self) -> String {
        self.s.text().to_owned()
    }
}

fn mtime(p: &Path) -> std::time::SystemTime {
    fs::metadata(p).unwrap().modified().unwrap()
}

// MARK: - switch race (anti-overwrite, P0)

/// Rapid switch(B1)→switch(B2) while B1 is still loading must NOT write the current text into
/// another file (writes go to `loaded`, not `target`).
#[test]
fn rapid_switch_does_not_corrupt_other_file() {
    let f = Fx::new(&[("A.md", "AAA"), ("B1.md", "BBB"), ("B2.md", "CCC")]);
    f.open("A.md");
    assert_eq!(f.text(), "AAA");
    f.s.switch_to(Some(rel("B1.md"))); // read of B1 still queued: target = B1, text = "AAA"
    f.s.switch_to(Some(rel("B2.md"))); // its flush is where the 1.x overwrite happened
    f.sched.settle();
    assert_eq!(f.disk("B1.md"), "BBB");
    assert_eq!(f.disk("A.md"), "AAA");
    assert_eq!(f.text(), "CCC");
    assert_eq!(f.s.loaded(), Some(rel("B2.md")));
}

/// Same race with unsaved typing in A: the edit lands in A, never in B1/B2.
#[test]
fn rapid_switch_with_unsaved_edit_lands_in_the_right_file() {
    let f = Fx::new(&[("A.md", "AAA"), ("B1.md", "BBB"), ("B2.md", "CCC")]);
    f.open("A.md");
    f.s.on_editor_text("AAA typed".into());
    f.s.switch_to(Some(rel("B1.md")));
    f.s.on_editor_text("must be ignored while switching".into());
    f.s.switch_to(Some(rel("B2.md")));
    f.sched.settle();
    f.sched.advance(2.0);
    f.sched.settle();
    assert_eq!(f.disk("A.md"), "AAA typed");
    assert_eq!(f.disk("B1.md"), "BBB");
    assert_eq!(f.disk("B2.md"), "CCC");
}

// MARK: - toggle / code edits

#[test]
fn toggle_check_unchecked_to_checked() {
    let f = Fx::new(&[]);
    f.s.set_text_for_test("- [ ] task");
    f.s.toggle_check(0);
    assert!(f.text().contains("- [x]"));
}

#[test]
fn toggle_check_checked_to_unchecked() {
    let f = Fx::new(&[]);
    f.s.set_text_for_test("- [X] task");
    f.s.toggle_check(0);
    assert_eq!(f.text(), "- [ ] task");
}

#[test]
fn toggle_check_out_of_range_no_crash() {
    let f = Fx::new(&[]);
    f.s.set_text_for_test("line");
    f.s.toggle_check(99);
    assert_eq!(f.text(), "line");
}

#[test]
fn replace_whole_text() {
    let f = Fx::new(&[]);
    f.s.set_text_for_test("old");
    f.s.replace_whole_text("new");
    assert_eq!(f.text(), "new");
    assert_eq!(f.events.borrow().last(), Some(&SessionEvent::TextReplaced));
}

#[test]
fn replace_focused_block() {
    let f = Fx::new(&[]);
    f.s.set_text_for_test("a\nold\nc");
    f.s.set_focused_block(Some(1), Some(2));
    f.s.replace_focused_block("new");
    assert_eq!(f.text(), "a\nnew\nc");
}

#[test]
fn insert_after_focused_block() {
    let f = Fx::new(&[]);
    f.s.set_text_for_test("a\nb");
    f.s.set_focused_block(None, Some(1));
    f.s.insert_after_focused_block("X");
    assert!(f.text().contains('X'));
    assert!(f.text().starts_with('a'));
    assert_eq!(f.text(), "a\n\nX\nb");
}

// MARK: - diskSnapshot: no write without real edits (anti phantom sort)

#[test]
fn flush_without_edits_does_not_touch_mtime() {
    let f = Fx::new(&[("note.md", "hello")]);
    f.open("note.md");
    let before = mtime(&f.path("note.md"));
    std::thread::sleep(Duration::from_millis(30));
    f.s.flush_save();
    assert_eq!(before, mtime(&f.path("note.md")));
}

#[test]
fn flush_with_edit_writes_and_bumps_mtime() {
    let f = Fx::new(&[("note.md", "hello")]);
    f.open("note.md");
    f.s.on_editor_text("hello edited".into());
    f.s.flush_save();
    assert_eq!(f.disk("note.md"), "hello edited");
    assert!(f.s.modified().is_some());
    assert!(f.events.borrow().contains(&SessionEvent::Saved));
}

// MARK: - reconcileExternal (git pull updated the open file)

#[test]
fn reconcile_external_reloads_when_no_local_edits() {
    let f = Fx::new(&[("note.md", "v1")]);
    f.open("note.md");
    fs::write(f.path("note.md"), "v2-from-remote").unwrap();
    f.s.reconcile_external();
    f.sched.settle();
    assert_eq!(f.text(), "v2-from-remote");
    assert_eq!(f.events.borrow().last(), Some(&SessionEvent::Reloaded));
    assert!(f.s.take_prepared_js().unwrap().starts_with("window.sageSetDoc(\"v2-from-remote\","));
}

#[test]
fn reconcile_external_keeps_local_edits() {
    let f = Fx::new(&[("note.md", "v1")]);
    f.open("note.md");
    f.s.on_editor_text("v1-local-edit".into());
    fs::write(f.path("note.md"), "v2-from-remote").unwrap();
    f.s.reconcile_external();
    f.sched.settle();
    assert_eq!(f.text(), "v1-local-edit");
}

#[test]
fn reconcile_external_noop_when_disk_unchanged() {
    let f = Fx::new(&[("note.md", "v1")]);
    f.open("note.md");
    f.events.borrow_mut().clear();
    f.s.reconcile_external();
    f.sched.settle();
    assert_eq!(f.text(), "v1");
    assert!(f.events.borrow().is_empty());
}

/// 2.0: typing that arrives while the reconcile read runs is not clobbered (Swift re-checked nothing
/// after its await).
#[test]
fn reconcile_external_rechecks_edits_after_read() {
    let f = Fx::new(&[("note.md", "v1")]);
    f.open("note.md");
    fs::write(f.path("note.md"), "v2").unwrap();
    f.s.reconcile_external();
    f.sched.run_jobs(); // read done, hop queued
    f.s.on_editor_text("typed meanwhile".into());
    f.sched.run_main();
    assert_eq!(f.text(), "typed meanwhile");
}

// MARK: - saves deferred during git sync

#[test]
fn debounced_save_deferred_during_git_sync() {
    let f = Fx::new(&[("note.md", "v1")]);
    f.open("note.md");
    f.s.git_sync_began();
    f.s.on_editor_text("typed during sync".into());
    f.sched.advance(0.9);
    f.sched.settle();
    assert_eq!(f.disk("note.md"), "v1", "debounced write must wait for the end of the sync");
    assert!(f.s.git_sync_ended(), "the deferred save is written when the sync ends");
    assert_eq!(f.disk("note.md"), "typed during sync");
}

#[test]
fn flush_save_writes_even_during_git_sync() {
    let f = Fx::new(&[("note.md", "v1")]);
    f.open("note.md");
    f.s.git_sync_began();
    f.s.on_editor_text("must flush".into());
    f.s.flush_save();
    assert_eq!(f.disk("note.md"), "must flush");
    assert!(!f.s.git_sync_ended(), "nothing deferred after a flush — reconcile runs");
}

#[test]
fn git_sync_ended_without_pending_save_allows_reconcile() {
    let f = Fx::new(&[]);
    f.s.git_sync_began();
    assert!(!f.s.git_sync_ended());
}

#[test]
fn stuck_git_sync_auto_ends_after_60s() {
    let f = Fx::new(&[("note.md", "v1")]);
    f.open("note.md");
    f.s.git_sync_began();
    f.s.on_editor_text("typed".into());
    f.sched.advance(1.0);
    f.sched.settle();
    assert_eq!(f.disk("note.md"), "v1");
    f.sched.advance(60.0);
    f.sched.settle();
    assert_eq!(f.disk("note.md"), "typed");
}

// MARK: - adoptWebText (unsent JS buffer pulled before a switch)

#[test]
fn adopt_web_text_applies_latest_buffer() {
    let f = Fx::new(&[("note.md", "v1")]);
    f.open("note.md");
    f.s.adopt_web_text("v1 плюс невысланный хвост".into());
    assert_eq!(f.text(), "v1 плюс невысланный хвост");
    f.s.flush_save();
    assert_eq!(f.disk("note.md"), "v1 плюс невысланный хвост");
}

#[test]
fn adopt_web_text_ignored_without_file() {
    let f = Fx::new(&[]);
    f.s.adopt_web_text("мусор".into());
    assert_eq!(f.text(), "");
}

#[test]
fn adopt_web_text_ignored_while_switching() {
    let f = Fx::new(&[("a.md", "AAA"), ("b.md", "BBB")]);
    f.open("a.md");
    f.s.switch_to(Some(rel("b.md")));
    f.s.adopt_web_text("не должен применяться".into());
    f.sched.settle();
    assert_eq!(f.text(), "BBB");
    assert_eq!(f.disk("b.md"), "BBB");
    assert_eq!(f.disk("a.md"), "AAA");
}

// MARK: - rename carry-over

#[test]
fn rename_carryover_preserves_unsaved_text() {
    let f = Fx::new(&[("Заметка.md", "# Заметка\n\n")]);
    f.open("Заметка.md");
    f.s.on_editor_text("# Заметка\n\nтело, набранное до переименования".into());
    fs::rename(f.path("Заметка.md"), f.path("Идеи.md")).unwrap();
    f.open("Идеи.md");
    assert_eq!(f.text(), "# Заметка\n\nтело, набранное до переименования");
    assert_eq!(f.disk("Идеи.md"), "# Заметка\n\nтело, набранное до переименования");
    assert!(!f.path("Заметка.md").exists(), "flush must not recreate the old path");
}

#[test]
fn rename_carryover_skipped_when_no_edits() {
    let f = Fx::new(&[("Заметка.md", "# Заметка\n\n")]);
    f.open("Заметка.md");
    fs::rename(f.path("Заметка.md"), f.path("Идеи.md")).unwrap();
    f.open("Идеи.md");
    assert_eq!(f.text(), "# Заметка\n\n");
}

#[test]
fn carryover_skipped_when_old_file_still_exists() {
    let f = Fx::new(&[("a.md", "# Заметка\n\n"), ("b.md", "# Заметка\n\n")]);
    f.open("a.md");
    f.s.on_editor_text("# Заметка\n\nправки для a".into());
    f.open("b.md");
    assert_eq!(f.text(), "# Заметка\n\n");
    assert_eq!(f.disk("a.md"), "# Заметка\n\nправки для a");
    assert_eq!(f.disk("b.md"), "# Заметка\n\n");
}

#[test]
fn carryover_skipped_when_new_content_differs() {
    let f = Fx::new(&[("a.md", "# A\n\n")]);
    f.open("a.md");
    f.s.on_editor_text("# A\n\nнесохранённое".into());
    fs::remove_file(f.path("a.md")).unwrap();
    fs::write(f.path("b.md"), "совсем другой контент").unwrap();
    f.open("b.md");
    assert_eq!(f.text(), "совсем другой контент");
    assert_eq!(f.disk("b.md"), "совсем другой контент");
}

// MARK: - onEditorText guards

#[test]
fn on_editor_text_ignored_when_no_file() {
    let f = Fx::new(&[]);
    f.s.on_editor_text("привнесённый текст".into());
    assert_eq!(f.text(), "");
}

#[test]
fn on_editor_text_applies_for_active_file() {
    let f = Fx::new(&[("a.md", "")]);
    f.open("a.md");
    f.s.on_editor_text("новый".into());
    assert_eq!(f.text(), "новый");
}

// MARK: - flushSave (synchronous)

#[test]
fn flush_save_writes_synchronously() {
    let f = Fx::new(&[("note.md", "old")]);
    f.open("note.md");
    f.s.on_editor_text("свежий контент".into());
    f.s.flush_save();
    assert_eq!(f.disk("note.md"), "свежий контент");
}

#[test]
fn flush_save_beats_pending_debounce() {
    let f = Fx::new(&[("note.md", "old")]);
    f.open("note.md");
    f.s.on_editor_text("через flush".into()); // 600 ms debounce armed…
    f.s.flush_save(); // …but the flush writes now
    assert_eq!(f.disk("note.md"), "через flush");
    f.sched.advance(1.0);
    f.sched.settle();
    assert_eq!(f.disk("note.md"), "через flush");
}

#[test]
fn debounced_save_writes_after_600ms_on_the_worker() {
    let f = Fx::new(&[("note.md", "old")]);
    f.open("note.md");
    f.s.on_editor_text("debounced".into());
    f.sched.advance(0.5);
    assert_eq!(f.sched.pending_jobs(), 0);
    f.sched.advance(0.2);
    assert_eq!(f.sched.pending_jobs(), 1);
    assert_eq!(f.disk("note.md"), "old");
    f.sched.settle();
    assert_eq!(f.disk("note.md"), "debounced");
    assert!(!f.s.is_dirty());
}

/// 2.0 ordering: a debounced write still queued on the worker must not land after a newer flush.
#[test]
fn stale_worker_write_never_lands_after_newer_flush() {
    let f = Fx::new(&[("note.md", "v0")]);
    f.open("note.md");
    f.s.on_editor_text("v1".into());
    f.sched.advance(0.7); // worker write of "v1" queued, not run
    f.s.on_editor_text("v2".into());
    f.s.flush_save(); // main writes v2
    f.sched.settle(); // the queued v1 write runs now
    assert_eq!(f.disk("note.md"), "v2");
    assert_eq!(f.s.disk_for_test(), "v2");
}

#[test]
fn debounced_save_skips_vanished_file() {
    let f = Fx::new(&[("note.md", "v0")]);
    f.open("note.md");
    f.s.on_editor_text("v1".into());
    fs::remove_file(f.path("note.md")).unwrap();
    f.sched.advance(0.7);
    f.sched.settle();
    assert!(!f.path("note.md").exists(), "a debounced save must not resurrect a deleted note");
    assert_eq!(f.s.flush_save(), FlushOutcome::Missing);
}

// MARK: - image flow

#[test]
fn save_asset_returns_note_relative_path_and_flush_writes_link() {
    let f = Fx::new(&[("Dir/note.md", "")]);
    f.open("Dir/note.md");
    let got = Rc::new(std::cell::RefCell::new(None));
    let g = got.clone();
    f.s.save_asset(vec![1, 2, 3], "png".into(), Box::new(move |r| *g.borrow_mut() = Some(r)));
    f.sched.settle();
    let rel_link = got.borrow().clone().unwrap().unwrap();
    assert!(rel_link.starts_with("assets/image-") && rel_link.ends_with(".png"), "{rel_link}");
    assert_eq!(fs::read(f.path("Dir").join(&rel_link)).unwrap(), vec![1, 2, 3]);
    // The web view inserts the markdown link and flushes (bypassing the debounce).
    f.s.on_editor_text(format!("![]({rel_link})"));
    f.s.flush_save();
    assert_eq!(f.disk("Dir/note.md"), format!("![]({rel_link})"));
}

// MARK: - switchTo

#[test]
fn switch_to_flushes_old_and_loads_new() {
    let f = Fx::new(&[("a.md", "A"), ("b.md", "B-content")]);
    f.open("a.md");
    f.s.on_editor_text("A-изменён".into());
    f.open("b.md");
    assert_eq!(f.s.target(), Some(rel("b.md")));
    assert_eq!(f.text(), "B-content");
    assert_eq!(f.disk("a.md"), "A-изменён");
    assert_eq!(f.events.borrow().last(), Some(&SessionEvent::Loaded));
    assert!(f.s.take_prepared_js().unwrap().starts_with("window.sageSetDoc(\"B-content\","));
}

#[test]
fn switch_to_nil_clears_text() {
    let f = Fx::new(&[("a.md", "A")]);
    f.open("a.md");
    f.s.switch_to(None);
    assert_eq!(f.s.target(), None);
    assert_eq!(f.text(), "");
}

#[test]
fn switch_to_missing_note_opens_empty_without_creating_it() {
    let f = Fx::new(&[("a.md", "A")]);
    f.open("a.md");
    f.open("gone.md");
    assert_eq!(f.text(), "");
    f.s.on_editor_text("x".into());
    f.s.flush_save();
    assert!(!f.path("gone.md").exists());
}

/// No data loss on rapid switching: a pseudo-random interleaving of typing, switches, debounce
/// ticks and worker/main progress; every note ends with exactly the last text typed into it.
#[test]
fn rapid_switching_stress_no_data_loss() {
    let names = ["n0.md", "n1.md", "n2.md", "n3.md"];
    let f = Fx::new(&names.iter().map(|n| (*n, "start")).collect::<Vec<_>>());
    let mut expected: std::collections::HashMap<&str, String> = names.iter().map(|n| (*n, "start".to_owned())).collect();
    let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    f.open(names[0]);
    for step in 0..3000 {
        match next() % 7 {
            0 | 1 => {
                // Typing reaches Rust only for the loaded note, outside a switch (the epoch filter
                // guarantees exactly this on the bridge).
                if !f.s.is_switching()
                    && let Some(l) = f.s.loaded()
                {
                    let t = format!("{} #{step}", l.as_str());
                    f.s.on_editor_text(t.clone());
                    let key = names.iter().find(|n| **n == l.as_str()).unwrap();
                    expected.insert(key, t);
                }
            }
            2 => f.s.switch_to(Some(rel(names[(next() % 4) as usize]))),
            3 => f.sched.advance(0.3),
            4 => f.sched.run_jobs(),
            5 => f.sched.run_main(),
            _ => f.sched.settle(),
        }
    }
    f.sched.settle();
    f.s.flush_save();
    f.sched.advance(5.0);
    f.sched.settle();
    for n in names {
        assert_eq!(f.disk(n), expected[n], "{n}");
    }
}

#[test]
fn store_exists_and_root() {
    let f = Fx::new(&[("a.md", "A")]);
    let v = Vault::open_with(&f.root, VaultOptions { watch: false, ..Default::default() }).unwrap();
    assert!(NoteStore::exists(&v, &rel("a.md")));
    assert!(!NoteStore::exists(&v, &rel("b.md")));
    assert_eq!(NoteStore::root(&v), f.root);
}
