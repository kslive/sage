//! Port of Projects/VaultService/Tests/VaultServiceTests.swift (17 tests), same names in snake_case.

mod common;

use std::fs;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{TempVault, child_names, exists, rp};
use sage_core::sidebar_prefs::{SidebarSort, sorted_for_sidebar};
use sage_vault::{NodeKind, RelPath};

// MARK: - createNote

#[test]
fn create_note_adds_md_and_content() {
    let t = TempVault::new();
    let v = t.open();
    let p = v.create_note_with(&RelPath::root(), "Hello", "body").unwrap();
    assert_eq!(p.name(), "Hello.md");
    assert_eq!(fs::read_to_string(t.root.join("Hello.md")).unwrap(), "body");
}

#[test]
fn create_note_unique_naming() {
    let t = TempVault::new();
    let v = t.open();
    let a = v.create_note(&RelPath::root(), "Note").unwrap();
    let b = v.create_note(&RelPath::root(), "Note").unwrap();
    assert_ne!(a, b);
    assert_eq!(a.name(), "Note.md");
    assert_eq!(b.name(), "Note 1.md");
}

#[test]
fn create_note_strips_slash() {
    let t = TempVault::new();
    let v = t.open();
    let p = v.create_note(&RelPath::root(), "a/b").unwrap();
    assert!(!p.name().contains('/'));
    assert_eq!(p.as_str(), "a-b.md");
}

/// A new note is EMPTY (no "# Name" template).
#[test]
fn create_note_empty_by_default() {
    let t = TempVault::new();
    let v = t.open();
    let p = v.create_note(&RelPath::root(), "Empty").unwrap();
    assert_eq!(fs::read_to_string(v.abs(&p).unwrap()).unwrap(), "");
}

// MARK: - createFolder

#[test]
fn create_folder_unique() {
    let t = TempVault::new();
    let v = t.open();
    let a = v.create_folder(&RelPath::root(), "F").unwrap();
    let b = v.create_folder(&RelPath::root(), "F").unwrap();
    assert_ne!(a, b);
    assert_eq!(b.as_str(), "F 1");
    assert!(fs::metadata(t.root.join("F")).unwrap().is_dir());
}

// MARK: - saveAsset

#[test]
fn save_asset_creates_assets_and_returns_relative() {
    let t = TempVault::new();
    t.note("Folder/note.md");
    let v = t.open();
    let rel = v.save_asset(&rp("Folder/note.md"), &[1, 2, 3], "png").unwrap();
    assert!(rel.as_str().starts_with("Folder/assets/"), "{rel}");
    assert!(rel.as_str().ends_with(".png"));
    assert_eq!(fs::read(t.root.join(rel.as_str())).unwrap(), [1, 2, 3]);
}

#[test]
fn save_asset_cleans_extension() {
    let t = TempVault::new();
    t.note("note.md");
    let v = t.open();
    let note = rp("note.md");
    assert!(v.save_asset(&note, &[1], ".PNG").unwrap().as_str().ends_with(".png")); // dot dropped, lowercase
    assert!(v.save_asset(&note, &[2], "").unwrap().as_str().ends_with(".png")); // empty → png
    assert!(v.save_asset(&note, &[3], " jpg ").unwrap().as_str().ends_with(".jpg")); // spaces trimmed
}

#[test]
fn save_asset_deduplicates_names() {
    let t = TempVault::new();
    t.note("note.md");
    let v = t.open();
    let mut rels = std::collections::HashSet::new();
    for i in 0u8..3 {
        rels.insert(v.save_asset(&rp("note.md"), &[i], "png").unwrap());
    }
    assert_eq!(rels.len(), 3, "asset names are unique (-1/-2)");
    for r in rels {
        assert!(exists(&t.root.join(r.as_str())));
    }
}

// MARK: - buildTree

#[test]
fn build_tree_hides_assets_and_dot_folders() {
    let t = TempVault::new();
    t.note("visible.md");
    t.write("assets/img.png", "x");
    t.folder(".git");
    t.folder("Sub");
    t.note("Sub/inner.md");
    let v = t.open();
    let names = child_names(&v, "");
    assert!(names.contains(&"visible.md".into()));
    assert!(names.contains(&"Sub".into()));
    assert!(!names.contains(&"assets".into()));
    assert!(!names.contains(&".git".into()));
}

#[test]
fn build_tree_sorts_folders_before_files() {
    let t = TempVault::new();
    t.note("z.md");
    t.folder("A");
    let v = t.open();
    let s = v.snapshot();
    let first = s.children(s.root)[0];
    assert_eq!(s.node(first).kind, NodeKind::Folder);
}

#[test]
fn build_tree_populates_modified_date() {
    let t = TempVault::new();
    t.note("note.md");
    let v = t.open();
    let s = v.snapshot();
    let n = s.node(s.find(&rp("note.md")).unwrap());
    assert!(n.modified > UNIX_EPOCH);
}

fn set_mtime(p: &std::path::Path, secs: u64) {
    let f = fs::File::options().write(true).open(p).unwrap();
    f.set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
}

/// An external add (as from Finder) shows up after a rebuild and sorts by the chosen mode; folders first.
#[test]
fn external_add_reflected_and_sorted_by_mode() {
    let t = TempVault::new();
    let apple = t.write("apple.md", "a");
    t.folder("Zeta");
    set_mtime(&apple, 1000);
    let v = t.open();
    let zebra = t.write("zebra.md", "z");
    set_mtime(&zebra, 9000);
    let s = v.refresh();
    let names = child_names(&v, "");
    assert!(names.contains(&"zebra.md".into()), "new file shown after rebuild");
    assert!(names.contains(&"Zeta".into()));

    let kids: Vec<_> = s.children(s.root).iter().map(|id| s.node(*id)).collect();
    let by_name: Vec<_> = sorted_for_sidebar(kids.clone(), SidebarSort::Name).iter().map(|n| n.name.clone()).collect();
    assert_eq!(by_name, ["Zeta", "apple.md", "zebra.md"]);
    let by_mod: Vec<_> = sorted_for_sidebar(kids, SidebarSort::Modified).iter().map(|n| n.name.clone()).collect();
    assert_eq!(by_mod[0], "Zeta");
    assert_eq!(by_mod[1..], ["zebra.md", "apple.md"]);
    assert!(s.node(s.find(&rp("zebra.md")).unwrap()).modified > SystemTime::UNIX_EPOCH + Duration::from_secs(8999));
}

// MARK: - rename / move / delete

#[test]
fn rename_file() {
    let t = TempVault::new();
    let v = t.open();
    let p = v.create_note(&RelPath::root(), "Old").unwrap();
    let renamed = v.rename(&p, "New").unwrap();
    assert_eq!(renamed.name(), "New.md");
    assert!(exists(&t.root.join("New.md")));
    assert!(!exists(&t.root.join("Old.md")));
}

#[test]
fn move_note() {
    let t = TempVault::new();
    let v = t.open();
    let p = v.create_note(&RelPath::root(), "M").unwrap();
    let dest = v.create_folder(&RelPath::root(), "Dest").unwrap();
    let moved = v.move_to(&p, &dest).unwrap();
    assert_eq!(moved.as_str(), "Dest/M.md");
    assert!(exists(&t.root.join("Dest/M.md")));
    assert!(!exists(&t.root.join("M.md")));
}

#[test]
fn delete_note_removes_file() {
    let t = TempVault::new();
    let v = t.open();
    let p = v.create_note(&RelPath::root(), "Del").unwrap();
    let trashed = v.trash_items(std::slice::from_ref(&p)).unwrap();
    assert!(!exists(&t.root.join("Del.md")));
    assert_eq!(trashed[0].path, p);
    assert!(trashed[0].trashed_to.starts_with(&t.trash), "eval/test trash dir, never ~/.Trash");
    assert!(v.snapshot().find(&p).is_none());
}

// MARK: - allMarkdownFiles / read-write

#[test]
fn all_markdown_files_recursive_only_md() {
    let t = TempVault::new();
    t.note("a.md");
    t.note("Sub/b.md");
    t.write("c.txt", "x");
    let v = t.open();
    let names: Vec<String> = v.all_markdown_files(&RelPath::root()).iter().map(|p| p.name().to_owned()).collect();
    assert!(names.contains(&"a.md".into()));
    assert!(names.contains(&"b.md".into()));
    assert!(!names.contains(&"c.txt".into()));
}

#[test]
fn read_write_roundtrip() {
    let t = TempVault::new();
    let v = t.open();
    let p = rp("rw.md");
    v.write_atomic(&p, "hello world", None).unwrap();
    assert_eq!(v.read(&p).unwrap().text, "hello world");
}
