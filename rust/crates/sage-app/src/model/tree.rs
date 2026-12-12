//! Flattened sidebar tree (`SidebarView.computeFlat`, `SidebarView.swift:341-361`; specs/05 §5.2): the rows
//! a `LazyVStack` renders, recomputed only when the snapshot, the sort or the expanded set changes. Only
//! expanded folders are visited, so the cost is O(visible rows), never O(vault).
//!
//! Ordering = `sortedFileNodes(_:by:)`: folders first, then notes. `TreeSnapshot` children are already in
//! the by-name order (localized, case-insensitive), so `Name` needs no sort; `Modified` is a stable sort by
//! `newest_descendant` (newest first) of that list — ties keep the by-name order, like Swift.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use sage_core::sidebar_prefs::SidebarSort;
use sage_vault::{NodeId, NodeKind, RelPath, TreeSnapshot};

/// One visible sidebar row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlatRow {
    pub id: NodeId,
    /// Stable row identity across snapshots: hash of the vault-relative path ([`row_key`]).
    pub key: u64,
    pub is_folder: bool,
    /// Folder shown open (chevron 90°, open-folder glyph).
    pub expanded: bool,
}

/// The cached flat list plus the snapshot its ids refer to.
#[derive(Clone)]
pub struct Flat {
    pub snapshot: Arc<TreeSnapshot>,
    pub rows: Rc<[FlatRow]>,
    pub sort: SidebarSort,
    /// `expanded` revision the rows were built from.
    pub expanded_rev: u64,
}

impl Flat {
    /// Index of the row showing `p`.
    pub fn index_of(&self, p: &RelPath) -> Option<usize> {
        let id = self.snapshot.find(p)?;
        self.rows.iter().position(|r| r.id == id)
    }

    pub fn path(&self, i: usize) -> &RelPath {
        &self.snapshot.node(self.rows[i].id).path
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

/// Children of `id` in sidebar order.
pub fn ordered_children(snap: &TreeSnapshot, id: NodeId, sort: SidebarSort) -> Vec<NodeId> {
    let kids = snap.children(id);
    match sort {
        SidebarSort::Name => kids.to_vec(),
        SidebarSort::Modified => {
            // Folders stay first (the snapshot lists folders, then notes); each group stable-sorted by date.
            let split = kids.iter().position(|k| snap.node(*k).kind == NodeKind::Note).unwrap_or(kids.len());
            let mut out = kids.to_vec();
            out[..split].sort_by_key(|k| Reverse(snap.node(*k).newest_descendant));
            out[split..].sort_by_key(|k| Reverse(snap.node(*k).newest_descendant));
            out
        }
    }
}

/// `computeFlat()`: top-level nodes of the vault, then the children of every expanded folder, depth first.
pub fn flatten(snap: &TreeSnapshot, expanded: &HashSet<RelPath>, sort: SidebarSort) -> Vec<FlatRow> {
    let mut out = Vec::new();
    // Explicit stack (deep vaults must not recurse); children pushed in reverse.
    let mut stack: Vec<NodeId> = ordered_children(snap, snap.root, sort).into_iter().rev().collect();
    while let Some(id) = stack.pop() {
        let n = snap.node(id);
        let is_folder = n.kind == NodeKind::Folder;
        let open = is_folder && expanded.contains(&n.path);
        out.push(FlatRow { id, key: row_key(&n.path), is_folder, expanded: open });
        if open {
            stack.extend(ordered_children(snap, id, sort).into_iter().rev());
        }
    }
    out
}

/// Row identity of `p` (`.id(node.id)` = the path in 1.1.0); also the scroll target id.
pub fn row_key(p: &RelPath) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    p.as_str().hash(&mut h);
    h.finish()
}

/// Ancestor folders of `p` that must be expanded so its row is visible (`sidebarAncestorFolderIDs`);
/// top level → empty, the node itself excluded, unknown path → empty.
pub fn ancestors_to_expand(snap: &TreeSnapshot, p: &RelPath) -> Vec<RelPath> {
    let Some(id) = snap.find(p) else { return Vec::new() };
    snap.ancestors(id).filter(|a| *a != snap.root).map(|a| snap.node(a).path.clone()).collect()
}

/// Number of `.md` notes anywhere in the vault (`vaultHasNotes`).
pub fn vault_has_notes(snap: &TreeSnapshot) -> bool {
    snap.node(snap.root).recursive_notes > 0
}

/// Indent of a row's content (`FileRow.indent`: `min(depth, 6) * 16 + 8`).
pub fn row_indent(depth: u16) -> f64 {
    f64::from(depth.min(6)) * 16.0 + 8.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, SystemTime};

    fn vault(spec: &[(&str, u64)]) -> (tempfile::TempDir, sage_vault::Vault) {
        let dir = tempfile::tempdir().unwrap();
        for (rel, age) in spec {
            let p = dir.path().join(rel);
            if rel.ends_with('/') {
                fs::create_dir_all(&p).unwrap();
            } else {
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(&p, "x").unwrap();
                let t = SystemTime::now() - Duration::from_secs(*age);
                fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
            }
        }
        let v = sage_vault::Vault::open_with(dir.path(), sage_vault::VaultOptions { watch: false, ..Default::default() }).unwrap();
        assert!(v.wait_ready(Duration::from_secs(5)));
        (dir, v)
    }

    fn names(snap: &TreeSnapshot, rows: &[FlatRow]) -> Vec<String> {
        rows.iter().map(|r| snap.node(r.id).path.as_str().to_owned()).collect()
    }

    fn set(ps: &[&str]) -> HashSet<RelPath> {
        ps.iter().map(|p| RelPath::new(p).unwrap()).collect()
    }

    #[test]
    fn collapsed_shows_top_level_folders_first() {
        let (_d, v) = vault(&[("b.md", 1), ("A/x.md", 1), ("a.md", 1), ("Z/", 0)]);
        let s = v.snapshot();
        assert_eq!(names(&s, &flatten(&s, &HashSet::new(), SidebarSort::Name)), ["A", "Z", "a.md", "b.md"]);
    }

    #[test]
    fn expanded_folders_are_visited_depth_first() {
        let (_d, v) = vault(&[("A/Sub/deep.md", 1), ("A/x.md", 1), ("b.md", 1)]);
        let s = v.snapshot();
        let rows = flatten(&s, &set(&["A", "A/Sub"]), SidebarSort::Name);
        assert_eq!(names(&s, &rows), ["A", "A/Sub", "A/Sub/deep.md", "A/x.md", "b.md"]);
        assert!(rows[0].expanded && rows[1].expanded && !rows[3].expanded);
        // A collapsed parent hides an expanded child.
        assert_eq!(names(&s, &flatten(&s, &set(&["A/Sub"]), SidebarSort::Name)), ["A", "b.md"]);
    }

    #[test]
    fn modified_sort_newest_first_folders_by_subtree_date() {
        let (_d, v) = vault(&[("Old/a.md", 5000), ("New/b.md", 10), ("old.md", 3000), ("new.md", 1), ("mid.md", 2000)]);
        let s = v.snapshot();
        assert_eq!(
            names(&s, &flatten(&s, &HashSet::new(), SidebarSort::Modified)),
            ["New", "Old", "new.md", "mid.md", "old.md"]
        );
    }

    #[test]
    fn ancestors_and_indent() {
        let (_d, v) = vault(&[("A/B/c.md", 1)]);
        let s = v.snapshot();
        let got: HashSet<RelPath> = ancestors_to_expand(&s, &RelPath::new("A/B/c.md").unwrap()).into_iter().collect();
        assert_eq!(got, set(&["A", "A/B"]));
        assert!(ancestors_to_expand(&s, &RelPath::new("A").unwrap()).is_empty());
        assert!(ancestors_to_expand(&s, &RelPath::new("nope.md").unwrap()).is_empty());
        assert_eq!(row_indent(0), 8.0);
        assert_eq!(row_indent(9), 104.0);
        assert!(vault_has_notes(&s));
    }
}
