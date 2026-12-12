//! Palette «Недавние» (`sage.search.recents`): a list of ABSOLUTE note paths, newest first, at most
//! [`MAX_RECENTS`] per vault (entries of other vaults are kept). `sage-app` calls [`push`] on note
//! open and stores the result via `sage_core::settings`; the palette shows
//! `SearchIndex::recents(&stored)`. Pure functions, no I/O.

use std::path::Path;

use crate::RelPath;

/// 1.1.0 showed 6 rows (`loadRecent().prefix(6)`).
pub const MAX_RECENTS: usize = 6;

/// True when `entry` is a note path inside `vault_root`.
pub fn belongs_to(entry: &str, vault_root: &Path) -> bool {
    Path::new(entry).strip_prefix(vault_root).is_ok_and(|r| !r.as_os_str().is_empty())
}

/// `list` with `note` moved/added to the front of its vault's entries, that vault capped at
/// [`MAX_RECENTS`]; other vaults' entries keep their order.
pub fn push(list: &[String], vault_root: &Path, note: &Path) -> Vec<String> {
    let note_s = note.to_string_lossy().to_string();
    let mut out = Vec::with_capacity(list.len() + 1);
    out.push(note_s.clone());
    let mut kept_here = 1;
    for e in list {
        if *e == note_s {
            continue;
        }
        if belongs_to(e, vault_root) {
            if kept_here >= MAX_RECENTS {
                continue;
            }
            kept_here += 1;
        }
        out.push(e.clone());
    }
    out
}

/// `list` without `note` (after delete) — or every entry under a deleted/moved folder.
pub fn remove(list: &[String], path: &Path) -> Vec<String> {
    list.iter().filter(|e| Path::new(e.as_str()) != path && !Path::new(e.as_str()).starts_with(path)).cloned().collect()
}

/// Rewrites entries after a rename/move (`from` → `to`, a note or a folder).
pub fn rename(list: &[String], from: &Path, to: &Path) -> Vec<String> {
    list.iter()
        .map(|e| match Path::new(e.as_str()).strip_prefix(from) {
            Ok(rest) if rest.as_os_str().is_empty() => to.to_string_lossy().to_string(),
            Ok(rest) => to.join(rest).to_string_lossy().to_string(),
            Err(_) => e.clone(),
        })
        .collect()
}

/// This vault's entries as vault-relative paths, newest first, at most [`MAX_RECENTS`].
/// (Existence is checked by the caller against the index.)
pub fn for_vault(list: &[String], vault_root: &Path) -> Vec<RelPath> {
    list.iter()
        .filter_map(|e| Path::new(e.as_str()).strip_prefix(vault_root).ok())
        .filter_map(|r| r.to_str().and_then(|s| RelPath::new(s).ok()))
        .filter(|r| !r.is_root())
        .take(MAX_RECENTS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_caps_per_vault_and_dedups() {
        let root = Path::new("/v");
        let mut l: Vec<String> = vec!["/other/x.md".into()];
        for i in 0..8 {
            l = push(&l, root, Path::new(&format!("/v/n{i}.md")));
        }
        l = push(&l, root, Path::new("/v/n5.md"));
        let here: Vec<&String> = l.iter().filter(|e| belongs_to(e, root)).collect();
        assert_eq!(here, ["/v/n5.md", "/v/n7.md", "/v/n6.md", "/v/n4.md", "/v/n3.md", "/v/n2.md"]);
        assert!(l.contains(&"/other/x.md".to_string()));
        let rel = for_vault(&l, root);
        assert_eq!(rel[0].as_str(), "n5.md");
        assert_eq!(rel.len(), 6);
    }

    #[test]
    fn rename_and_remove() {
        let l = vec!["/v/A/n.md".to_string(), "/v/b.md".to_string()];
        let r = rename(&l, Path::new("/v/A"), Path::new("/v/B"));
        assert_eq!(r[0], "/v/B/n.md");
        assert_eq!(remove(&r, Path::new("/v/B")), ["/v/b.md"]);
    }
}
