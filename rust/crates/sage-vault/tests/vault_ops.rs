//! 2.0 contract of the vault operations beyond the 1.x port (ARCHITECTURE §6.2).

mod common;

use std::fs;
use std::sync::{Arc, Mutex};

use common::{TempVault, exists, rp};
use sage_vault::{NodeKind, RelPath, TrashPolicy, Vault, VaultError, VaultEvent, VaultOptions};

#[test]
fn rename_rules() {
    let t = TempVault::new();
    t.note("a.md");
    t.note("b.md");
    t.folder("Dir");
    let v = t.open();
    // Existing target → NameTaken, nothing overwritten.
    assert_eq!(v.rename(&rp("a.md"), "b"), Err(VaultError::NameTaken(rp("b.md"))));
    assert_eq!(fs::read_to_string(t.root.join("b.md")).unwrap(), "# note\n");
    // Empty / whitespace → unchanged (1.x), trailing .md and spaces trimmed, '/' → '-'.
    assert_eq!(v.rename(&rp("a.md"), "   ").unwrap(), rp("a.md"));
    assert_eq!(v.rename(&rp("a.md"), "  x/y.md ").unwrap(), rp("x-y.md"));
    // Case-only rename of the same file on case-insensitive APFS is allowed.
    assert_eq!(v.rename(&rp("x-y.md"), "X-Y").unwrap(), rp("X-Y.md"));
    assert!(fs::read_dir(&t.root).unwrap().any(|e| e.unwrap().file_name() == "X-Y.md"));
    // Folders keep no extension.
    assert_eq!(v.rename(&rp("Dir"), "Папка 2").unwrap(), rp("Папка 2"));
    assert!(matches!(v.rename(&rp("b.md"), ".."), Err(VaultError::InvalidName(_))));
    assert_eq!(v.rename(&RelPath::root(), "x"), Err(VaultError::RootNotAllowed));
    let s = v.snapshot();
    assert!(s.find(&rp("Папка 2")).is_some() && s.find(&rp("Dir")).is_none());
}

#[test]
fn move_rules() {
    let t = TempVault::new();
    t.note("A/n.md");
    t.note("B/n.md");
    t.folder("A/Sub");
    let v = t.open();
    assert_eq!(v.move_to(&rp("A/n.md"), &rp("B")), Err(VaultError::Exists(rp("B/n.md"))));
    assert_eq!(v.move_to(&rp("A"), &rp("A/Sub")), Err(VaultError::MoveIntoItself(rp("A"))));
    assert_eq!(v.move_to(&rp("A"), &rp("A")), Err(VaultError::MoveIntoItself(rp("A"))));
    assert_eq!(v.move_to(&rp("A/n.md"), &rp("Nope")), Err(VaultError::NotFound(rp("Nope"))));
    assert_eq!(v.move_to(&rp("A"), &rp("B")).unwrap(), rp("B/A"));
    assert!(exists(&t.root.join("B/A/n.md")));
    assert_eq!(v.snapshot().node(v.snapshot().find(&rp("B")).unwrap()).recursive_notes, 2);
}

#[test]
fn write_atomic_etag_and_errors() {
    let t = TempVault::new();
    t.write("n.md", "one");
    fs::write(t.root.join("bin.md"), [0xff, 0xfe, 0x00]).unwrap();
    let v = t.open();
    let n = rp("n.md");
    let first = v.read(&n).unwrap();
    assert_eq!(first.etag, v.read(&n).unwrap().etag, "stable etag");
    let e2 = v.write_atomic(&n, "two", Some(&first.etag)).unwrap();
    assert_eq!(v.read(&n).unwrap().etag, e2);
    // Stale: someone else wrote in between.
    match v.write_atomic(&n, "three", Some(&first.etag)) {
        Err(VaultError::StaleEtag { current }) => assert_eq!(current, e2),
        other => panic!("{other:?}"),
    }
    assert_eq!(fs::read_to_string(t.root.join("n.md")).unwrap(), "two");
    assert_eq!(v.write_atomic(&rp("gone.md"), "x", Some(&e2)), Err(VaultError::NotFound(rp("gone.md"))));
    assert_eq!(v.write_atomic(&rp("NoDir/x.md"), "x", None), Err(VaultError::NotFound(rp("NoDir"))));
    assert_eq!(v.read(&rp("bin.md")), Err(VaultError::NotUtf8(rp("bin.md"))));
    assert_eq!(v.read(&rp("missing.md")), Err(VaultError::NotFound(rp("missing.md"))));
    t.folder("F");
    assert_eq!(v.read(&rp("F")), Err(VaultError::IsAFolder(rp("F"))));
    // Snapshot follows the write (size patched without a rebuild).
    let s = v.snapshot();
    assert_eq!(s.node(s.find(&n).unwrap()).size, 3);
}

#[test]
fn write_new_and_exact_folder() {
    let t = TempVault::new();
    let v = t.open();
    v.write_new(&rp("x.md"), "a").unwrap();
    assert_eq!(v.write_new(&rp("x.md"), "b"), Err(VaultError::Exists(rp("x.md"))));
    assert_eq!(v.write_new(&rp("X.MD"), "b"), Err(VaultError::Exists(rp("X.MD"))), "case-insensitive volume");
    assert_eq!(fs::read_to_string(t.root.join("x.md")).unwrap(), "a");
    v.create_folder_exact(&rp("F")).unwrap();
    assert_eq!(v.create_folder_exact(&rp("F")), Err(VaultError::Exists(rp("F"))));
    assert_eq!(v.create_folder_exact(&rp("G/H")), Err(VaultError::NotFound(rp("G"))));
    fs::write(t.root.join("F/.DS_Store"), "x").unwrap();
    v.remove_empty_dir(&rp("F")).unwrap();
    assert!(!exists(&t.root.join("F")));
    t.note("K/n.md");
    assert_eq!(v.remove_empty_dir(&rp("K")), Err(VaultError::NotEmpty(rp("K"))));
}

#[test]
fn invalid_names_rejected() {
    let t = TempVault::new();
    let v = t.open();
    for bad in ["", ".md", "..", "."] {
        assert!(matches!(v.create_note(&RelPath::root(), bad), Err(VaultError::InvalidName(_))), "{bad:?}");
    }
    assert!(matches!(v.create_folder(&RelPath::root(), ""), Err(VaultError::InvalidName(_))));
    t.note("n.md");
    assert!(matches!(v.save_asset(&rp("n.md"), &[1], "p/ng"), Err(VaultError::InvalidName(_))));
}

#[test]
fn trash_items_nested_and_unique_names() {
    let t = TempVault::new();
    t.note("A/x.md");
    t.note("A/B/y.md");
    t.note("C/x.md");
    let v = t.open();
    let out = v.trash_items(&[rp("A/B/y.md"), rp("A"), rp("C/x.md")]).unwrap();
    // A/B/y.md is covered by A.
    assert_eq!(out.iter().map(|t| t.path.as_str()).collect::<Vec<_>>(), ["A", "C/x.md"]);
    assert!(out[1].trashed_to.ends_with("x.md"));
    // Same name again → unique name in the trash dir.
    t.note("x.md");
    let again = v.trash_items(&[rp("x.md")]).unwrap();
    assert!(again[0].trashed_to.ends_with("x 1.md"), "{:?}", again[0].trashed_to);
    assert_eq!(v.trash(&[rp("missing.md")]), Err(VaultError::NotFound(rp("missing.md"))));
    // Root + the now-empty folder C.
    assert_eq!(v.snapshot().len(), 2);
}

/// NSFileManager trashItem (1.x). Ignored by default: it puts a synthetic file into the owner's ~/.Trash
/// (the Dock's Trash icon changes) — run manually: `cargo test -p sage-vault -- --ignored system_trash`.
#[test]
#[ignore = "touches ~/.Trash (Dock icon); run manually"]
fn system_trash_moves_to_user_trash() {
    let t = TempVault::new();
    let v = Vault::open_with(&t.root, VaultOptions { watch: false, trash: TrashPolicy::System }).unwrap();
    v.wait_ready(std::time::Duration::from_secs(5));
    let p = v.create_note(&RelPath::root(), "sage-vault-trash-test").unwrap();
    let out = v.trash_items(std::slice::from_ref(&p)).unwrap();
    assert!(!exists(&t.root.join(p.as_str())));
    assert!(exists(&out[0].trashed_to), "{:?}", out[0].trashed_to);
    fs::remove_file(&out[0].trashed_to).unwrap();
}

#[test]
fn own_ops_emit_tree_changed_never_external() {
    let t = TempVault::new();
    let v = t.open();
    let events: Arc<Mutex<Vec<VaultEvent>>> = Arc::default();
    let sink = events.clone();
    let _sub = v.subscribe(Arc::new(move |e| sink.lock().unwrap().push(e.clone())));
    let n = v.create_note(&RelPath::root(), "N").unwrap();
    v.write_atomic(&n, "text", None).unwrap();
    let r = v.rename(&n, "M").unwrap();
    let ev = events.lock().unwrap().clone();
    assert!(ev.iter().all(|e| matches!(e, VaultEvent::TreeChanged { .. })), "{ev:?}");
    let gens: Vec<u64> = ev.iter().map(|e| if let VaultEvent::TreeChanged { generation, .. } = e { *generation } else { 0 }).collect();
    assert!(gens.windows(2).all(|w| w[0] < w[1]), "{gens:?}");
    assert_eq!(
        ev.last(),
        Some(&VaultEvent::TreeChanged { generation: *gens.last().unwrap(), changed: vec![n.clone(), r.clone()] })
    );
    drop(_sub);
    v.create_note(&RelPath::root(), "After").unwrap();
    assert_eq!(events.lock().unwrap().len(), ev.len(), "unsubscribed on drop");
}

#[test]
fn snapshot_counts_and_order() {
    let t = TempVault::new();
    t.note("Work/U/Meetings/2026-12-01.md");
    t.note("Work/U/Meetings/2026-12-02.md");
    t.note("Work/W/Meetings/2026-12-01.md");
    t.note("Work/readme.md");
    t.note("Work/Alpha.md");
    t.folder("Work/Empty");
    t.write("Work/notes.txt", "x");
    t.write("Work/UPPER.MD", "x");
    let v = t.open();
    let s = v.snapshot();
    let work = s.node(s.find(&rp("Work")).unwrap());
    assert_eq!((work.direct_notes, work.direct_folders, work.recursive_notes, work.recursive_folders), (3, 3, 6, 5));
    assert_eq!(work.depth, 0);
    let m = s.find(&rp("Work/U/Meetings")).unwrap();
    assert_eq!(s.node(m).depth, 2);
    let names: Vec<_> = s.children(s.find(&rp("Work")).unwrap()).iter().map(|c| s.node(*c).name.as_str()).collect();
    assert_eq!(names, ["Empty", "U", "W", "Alpha.md", "readme.md", "UPPER.MD"]);
    let under: Vec<_> = s.notes_under(s.find(&rp("Work")).unwrap()).map(|n| n.path.as_str()).collect();
    assert_eq!(
        under,
        ["Work/U/Meetings/2026-12-01.md", "Work/U/Meetings/2026-12-02.md", "Work/W/Meetings/2026-12-01.md", "Work/Alpha.md", "Work/readme.md", "Work/UPPER.MD"]
    );
    let up = s.node(s.find(&rp("Work/UPPER.MD")).unwrap());
    assert_eq!((up.kind, up.display_name()), (NodeKind::Note, "UPPER.MD"), "Swift withoutMDExtension is case-sensitive");
    assert_eq!(s.node(s.find(&rp("Work/readme.md")).unwrap()).display_name(), "readme");
    let anc: Vec<_> = s.ancestors(m).map(|a| s.node(a).path.as_str().to_owned()).collect();
    assert_eq!(anc, ["Work/U", "Work", ""]);
}
