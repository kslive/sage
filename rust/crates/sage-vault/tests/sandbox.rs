//! Sandbox (spec 02 R8): `..`, absolute paths, symlinks escaping the root, dangling links, NFC/NFD names.

mod common;

use std::fs;
use std::os::unix::fs::symlink;

use common::{TempVault, rp};
use sage_vault::{RelPath, VaultError};

#[test]
fn parent_segments_never_parse() {
    for bad in ["..", "../outside.md", "Work/../../outside.md", "a/b/../../..", "/..", "./../x"] {
        assert!(matches!(RelPath::new(bad), Err(VaultError::InvalidPath(_))), "{bad}");
    }
    // Deserialisation validates too (paths arriving from tool JSON).
    assert!(serde_json::from_str::<RelPath>("\"Work/../../etc\"").is_err());
}

#[test]
fn absolute_paths_stay_inside_or_are_rejected() {
    let t = TempVault::new();
    t.write("etc/passwd", "vault copy");
    let v = t.open();
    // A leading '/' means "from the vault root" — it can never address the real /etc.
    let p = rp("/etc/passwd");
    assert_eq!(p.as_str(), "etc/passwd");
    assert_eq!(v.abs(&p).unwrap(), t.root.join("etc/passwd"));
    assert_eq!(v.read(&p).unwrap().text, "vault copy");
    // OS paths outside the vault have no RelPath.
    assert_eq!(v.rel(std::path::Path::new("/etc/passwd")), None);
    assert_eq!(v.rel(&t.root.join("../outside.md")), None);
    assert_eq!(v.rel(&t.root.join("Work/a b.md")), Some(rp("Work/a b.md")));
    assert_eq!(v.rel(&t.root), Some(RelPath::root()));
    // Non-canonical spelling of the root (/var → /private/var) still maps.
    let alt = t.root.to_str().unwrap().strip_prefix("/private").map(std::path::PathBuf::from);
    if let Some(alt) = alt {
        assert_eq!(v.rel(&alt.join("etc/passwd")), Some(rp("etc/passwd")));
    }
}

#[test]
fn symlinks_escaping_the_root_are_refused() {
    let t = TempVault::new();
    let outside = tempfile::tempdir().unwrap();
    let out = fs::canonicalize(outside.path()).unwrap();
    fs::write(out.join("secret.md"), "outside").unwrap();
    symlink(&out, t.root.join("escape")).unwrap();
    symlink(out.join("secret.md"), t.root.join("leak.md")).unwrap();
    symlink(t.root.join("missing-target.md"), t.root.join("dangling.md")).unwrap();
    let v = t.open();

    assert_eq!(v.abs(&rp("escape/secret.md")), Err(VaultError::OutsideVault));
    assert_eq!(v.read(&rp("escape/secret.md")), Err(VaultError::OutsideVault));
    assert_eq!(v.read(&rp("leak.md")), Err(VaultError::OutsideVault));
    assert_eq!(v.write_atomic(&rp("escape/new.md"), "x", None), Err(VaultError::OutsideVault));
    assert_eq!(v.write_atomic(&rp("leak.md"), "x", None), Err(VaultError::OutsideVault));
    assert_eq!(v.create_note(&rp("escape"), "n"), Err(VaultError::OutsideVault));
    assert_eq!(v.move_to(&rp("leak.md"), &rp("escape")), Err(VaultError::OutsideVault));
    assert_eq!(v.read(&rp("dangling.md")), Err(VaultError::OutsideVault));
    assert_eq!(fs::read_to_string(out.join("secret.md")).unwrap(), "outside");
    assert_eq!(fs::read_dir(&out).unwrap().count(), 1, "nothing created outside the vault");
    // The tree never lists escaping links.
    let s = v.snapshot();
    assert!(s.find(&rp("escape")).is_none() && s.find(&rp("leak.md")).is_none() && s.find(&rp("dangling.md")).is_none());
}

#[test]
fn symlinks_inside_the_root_resolve() {
    let t = TempVault::new();
    t.write("Real/n.md", "real");
    symlink(t.root.join("Real"), t.root.join("Alias")).unwrap();
    symlink(t.root.join("Real/n.md"), t.root.join("link.md")).unwrap();
    let v = t.open();
    assert_eq!(v.read(&rp("Alias/n.md")).unwrap().text, "real");
    assert_eq!(v.read(&rp("link.md")).unwrap().text, "real");
    // Writing through an inside link replaces the target; the link stays a link.
    v.write_atomic(&rp("link.md"), "via link", None).unwrap();
    assert!(fs::symlink_metadata(t.root.join("link.md")).unwrap().file_type().is_symlink());
    assert_eq!(fs::read_to_string(t.root.join("Real/n.md")).unwrap(), "via link");
    // Tree: symlinked .md inside the vault is listed; symlinked folders are not descended (1.x).
    let s = v.snapshot();
    assert!(s.find(&rp("link.md")).is_some());
    assert!(s.find(&rp("Alias")).is_none());
    // Renaming the link renames the link, not its target.
    v.rename(&rp("link.md"), "renamed").unwrap();
    assert!(fs::symlink_metadata(t.root.join("renamed.md")).unwrap().file_type().is_symlink());
    assert!(t.root.join("Real/n.md").exists());
}

#[test]
fn nfc_and_nfd_names_resolve_to_one_file() {
    let t = TempVault::new();
    // "Встреча с Йоханом.md" with Й decomposed (И + U+0306) and "Café/" with e + U+0301, as Finder/HFS+ copies store them.
    let nfd_dir = "Cafe\u{301}";
    let nfd_file = "Встреча с \u{418}\u{306}оханом.md";
    t.write(&format!("{nfd_dir}/{nfd_file}"), "decomposed on disk");
    let v = t.open();
    let nfc = rp("Café/Встреча с Йоханом.md");
    let nfd = RelPath::new(&format!("{nfd_dir}/{nfd_file}")).unwrap();
    assert_eq!(nfc, nfd, "RelPath is NFC");
    let s = v.snapshot();
    let id = s.find(&nfc).expect("snapshot keyed by NFC");
    assert_eq!(s.node(id).name, "Встреча с Йоханом.md");
    assert_eq!(v.read(&nfc).unwrap().text, "decomposed on disk");
    v.write_atomic(&nfc, "written via NFC", None).unwrap();
    let entries: Vec<_> = fs::read_dir(t.root.join("Café")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(entries.len(), 1, "no second file under the other normalization: {entries:?}");
    assert_eq!(v.read(&nfd).unwrap().text, "written via NFC");
    assert_eq!(v.rel(&t.root.join(nfd_dir).join(nfd_file)), Some(nfc));
}
