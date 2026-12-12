//! Immutable tree snapshot + the builder (VaultService.swift:10-47, `buildTree`).
//!
//! Rules (1.1.0): skip hidden entries (dot names and the Finder hidden flag — `.skipsHiddenFiles`) and
//! folders named `assets`; notes are `*.md` (case-insensitive); folders first, then files, each in
//! Foundation `localizedCaseInsensitiveCompare` order of the full name. Ids are DFS pre-order, so a
//! node's subtree is the contiguous id range `[id, subtree_end)`.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::ops::Range;
use std::os::macos::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use objc2::rc::Retained;
use objc2_foundation::NSString;

use crate::RelPath;
use crate::atomic::is_stale_temp;
use crate::collate::Collator;
use crate::relpath::nfc;

/// `UF_HIDDEN` (sys/stat.h): Finder "hidden" flag, honoured by `.skipsHiddenFiles`.
const UF_HIDDEN: u32 = 0x0000_8000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(u32);

impl NodeId {
    /// The root of every snapshot.
    pub const ROOT: NodeId = NodeId(0);

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NodeKind {
    Folder,
    Note,
}

#[derive(Clone, Debug)]
pub struct Node {
    pub path: RelPath,
    /// File or folder name as on disk (NFC), notes keep `.md` (Swift `FileNode.name`). The root's name
    /// is the vault folder name.
    pub name: String,
    pub kind: NodeKind,
    /// Swift `FileNode.depth`: the root and its direct children are 0, grandchildren 1, …
    pub depth: u16,
    /// Content modification date (`UNIX_EPOCH` when unavailable).
    pub modified: SystemTime,
    /// Bytes (notes); folders report the directory entry size.
    pub size: u64,
    pub direct_notes: u32,
    pub direct_folders: u32,
    pub recursive_notes: u32,
    pub recursive_folders: u32,
    /// max(own mtime, every descendant's mtime) — Swift `FileNode.effectiveModified`.
    pub newest_descendant: SystemTime,
    pub parent: Option<NodeId>,
    children: Range<u32>,
    subtree_end: u32,
}

impl Node {
    pub fn is_folder(&self) -> bool {
        self.kind == NodeKind::Folder
    }

    pub fn is_note(&self) -> bool {
        self.kind == NodeKind::Note
    }

    /// Sidebar label: notes drop a trailing `.md` (exact case, Swift `withoutMDExtension`), folders as is.
    pub fn display_name(&self) -> &str {
        match self.kind {
            NodeKind::Note => self.name.strip_suffix(".md").unwrap_or(&self.name),
            NodeKind::Folder => &self.name,
        }
    }
}

/// Sidebar ordering (`sage_core::sidebar_prefs::sorted_for_sidebar`) on snapshot nodes; folders sort by
/// `newest_descendant` (Swift `effectiveModified`).
impl sage_core::sidebar_prefs::SidebarItem for &Node {
    fn sidebar_name(&self) -> &str {
        &self.name
    }
    fn sidebar_is_folder(&self) -> bool {
        self.kind == NodeKind::Folder
    }
    fn sidebar_modified(&self) -> Option<SystemTime> {
        Some(self.newest_descendant)
    }
}

#[derive(Clone, Debug)]
pub struct TreeSnapshot {
    pub generation: u64,
    pub root: NodeId,
    nodes: Vec<Node>,
    child_ids: Vec<NodeId>,
    by_path: HashMap<RelPath, NodeId>,
}

impl TreeSnapshot {
    /// A root-only snapshot (before the first build, or when the root is missing).
    pub fn empty(generation: u64, root_name: &str) -> TreeSnapshot {
        let root = Node {
            path: RelPath::root(),
            name: root_name.to_owned(),
            kind: NodeKind::Folder,
            depth: 0,
            modified: UNIX_EPOCH,
            size: 0,
            direct_notes: 0,
            direct_folders: 0,
            recursive_notes: 0,
            recursive_folders: 0,
            newest_descendant: UNIX_EPOCH,
            parent: None,
            children: 0..0,
            subtree_end: 1,
        };
        let mut by_path = HashMap::new();
        by_path.insert(RelPath::root(), NodeId(0));
        TreeSnapshot { generation, root: NodeId(0), nodes: vec![root], child_ids: Vec::new(), by_path }
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.index()]
    }

    pub fn find(&self, p: &RelPath) -> Option<NodeId> {
        self.by_path.get(p).copied()
    }

    /// Resolve a decoded chat citation without walking the disk on the UI thread. A broken
    /// qualified path must not silently open a different note with the same leaf name.
    pub fn chat_target(&self, target: &str, cwd: &RelPath) -> Option<&Node> {
        let rel = RelPath::new(target).ok()?;
        if rel.is_root() || rel.is_hidden() { return None; }
        let folder = target.ends_with('/');
        let exact = |p: &RelPath| {
            if let Some(id) = self.find(p) {
                let n = self.node(id);
                return (!folder || n.is_folder()).then_some(n);
            }
            if folder || p.as_str().to_lowercase().ends_with(".md") { return None; }
            let md = RelPath::new(&format!("{p}.md")).ok()?;
            self.find(&md).map(|id| self.node(id)).filter(|n| n.is_note())
        };
        if let Some(n) = exact(&rel) { return Some(n); }
        if target.starts_with('/') { return None; }
        if !cwd.is_root() && let Some(n) = exact(&cwd.join_rel(&rel)) { return Some(n); }
        if rel.as_str().contains('/') { return None; }
        let key = rel.as_str().to_lowercase();
        let mut matches = self.nodes().map(|(_, n)| n).filter(|n| {
            n.is_folder() == folder && !n.path.is_root() &&
                (n.name.to_lowercase() == key || n.display_name().to_lowercase() == key)
        });
        let only = matches.next()?;
        matches.next().is_none().then_some(only)
    }

    /// Children in tree order (folders first, then notes; localized case-insensitive by name).
    pub fn children(&self, id: NodeId) -> &[NodeId] {
        let r = &self.nodes[id.index()].children;
        &self.child_ids[r.start as usize..r.end as usize]
    }

    /// Every note in the subtree of `id` (DFS pre-order = tree order).
    pub fn notes_under(&self, id: NodeId) -> impl Iterator<Item = &Node> {
        self.subtree(id).filter(|n| n.kind == NodeKind::Note)
    }

    /// `id` and all its descendants, DFS pre-order.
    pub fn subtree(&self, id: NodeId) -> impl Iterator<Item = &Node> {
        let end = self.nodes[id.index()].subtree_end as usize;
        self.nodes[id.index()..end].iter()
    }

    /// Parent chain from `id`'s parent up to the root.
    pub fn ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.nodes[id.index()].parent, |p| self.nodes[p.index()].parent)
    }

    /// Node count including the root.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    pub fn nodes(&self) -> impl Iterator<Item = (NodeId, &Node)> {
        self.nodes.iter().enumerate().map(|(i, n)| (NodeId(i as u32), n))
    }

    /// Copy with one note's `modified`/`size` replaced and its ancestors' `newest_descendant` raised —
    /// the cheap path after an own content write (no structural change). `None` when the change could
    /// lower an ancestor's newest date (caller rebuilds instead).
    pub(crate) fn with_note_updated(&self, id: NodeId, modified: SystemTime, size: u64, generation: u64) -> Option<TreeSnapshot> {
        let old = &self.nodes[id.index()];
        if old.kind != NodeKind::Note || modified < old.modified {
            return None;
        }
        let mut next = self.clone();
        next.generation = generation;
        {
            let n = &mut next.nodes[id.index()];
            n.modified = modified;
            n.size = size;
            n.newest_descendant = modified;
        }
        let mut cur = next.nodes[id.index()].parent;
        while let Some(p) = cur {
            let n = &mut next.nodes[p.index()];
            if n.newest_descendant < modified {
                n.newest_descendant = modified;
            }
            cur = n.parent;
        }
        Some(next)
    }
}

fn mtime(meta: &fs::Metadata) -> SystemTime {
    meta.modified().unwrap_or(UNIX_EPOCH)
}

struct Entry {
    name: String,
    key: Retained<NSString>,
    abs: PathBuf,
    meta: fs::Metadata,
}

pub(crate) struct Builder<'a> {
    root_abs: &'a Path,
    collator: Collator,
    nodes: Vec<Node>,
    child_ids: Vec<NodeId>,
    by_path: HashMap<RelPath, NodeId>,
}

/// Builds a snapshot of `root_abs` (canonical). Errors only when the root itself can't be read.
pub(crate) fn build(root_abs: &Path, generation: u64) -> io::Result<TreeSnapshot> {
    objc2::rc::autoreleasepool(|_| {
        let root_meta = fs::metadata(root_abs)?;
        if !root_meta.is_dir() {
            return Err(io::Error::new(io::ErrorKind::NotADirectory, "vault root is not a folder"));
        }
        // Fail loudly when the root itself is unreadable (sub-folders degrade to empty like Swift's `try?`).
        fs::read_dir(root_abs)?;
        let root_name = root_abs.file_name().and_then(OsStr::to_str).map(nfc).unwrap_or_default();
        let mut b = Builder {
            root_abs,
            collator: Collator::new(),
            nodes: Vec::with_capacity(1024),
            child_ids: Vec::with_capacity(1024),
            by_path: HashMap::with_capacity(1024),
        };
        b.nodes.push(Node {
            path: RelPath::root(),
            name: root_name,
            kind: NodeKind::Folder,
            depth: 0,
            modified: mtime(&root_meta),
            size: root_meta.len(),
            direct_notes: 0,
            direct_folders: 0,
            recursive_notes: 0,
            recursive_folders: 0,
            newest_descendant: mtime(&root_meta),
            parent: None,
            children: 0..0,
            subtree_end: 1,
        });
        b.by_path.insert(RelPath::root(), NodeId(0));
        b.visit_dir(root_abs.to_path_buf(), NodeId(0), 0);
        Ok(TreeSnapshot { generation, root: NodeId(0), nodes: b.nodes, child_ids: b.child_ids, by_path: b.by_path })
    })
}

impl Builder<'_> {
    /// Symlinks: followed only when the target stays inside the vault (sandbox R8); symlinked folders
    /// are never descended (Swift: a symlink URL is not `isDirectory`, so it is skipped).
    fn resolve_link(&self, abs: &Path) -> Option<fs::Metadata> {
        let target = fs::canonicalize(abs).ok()?;
        if !target.starts_with(self.root_abs) {
            return None;
        }
        let meta = fs::metadata(&target).ok()?;
        meta.is_file().then_some(meta)
    }

    fn read_entries(&self, dir: &Path) -> (Vec<Entry>, Vec<Entry>) {
        let (mut dirs, mut files) = (Vec::new(), Vec::new());
        let Ok(rd) = fs::read_dir(dir) else { return (dirs, files) };
        for e in rd.flatten() {
            let os_name = e.file_name();
            let Some(raw) = os_name.to_str() else { continue };
            if raw.starts_with('.') {
                if is_stale_temp(raw) {
                    let _ = fs::remove_file(e.path());
                }
                continue;
            }
            let Ok(lmeta) = e.metadata() else { continue };
            if lmeta.st_flags() & UF_HIDDEN != 0 {
                continue;
            }
            let abs = e.path();
            let name = nfc(raw);
            let ft = lmeta.file_type();
            if ft.is_dir() {
                if name != "assets" {
                    dirs.push(Entry { key: self.collator.key(&name), name, abs, meta: lmeta });
                }
                continue;
            }
            let is_md = Path::new(&name).extension().is_some_and(|x| x.eq_ignore_ascii_case("md"));
            if !is_md {
                continue;
            }
            let meta = if ft.is_symlink() {
                match self.resolve_link(&abs) {
                    Some(m) => m,
                    None => continue,
                }
            } else if ft.is_file() {
                lmeta
            } else {
                continue;
            };
            files.push(Entry { key: self.collator.key(&name), name, abs, meta });
        }
        let c = &self.collator;
        let order = |a: &Entry, b: &Entry| c.compare(&a.key, &b.key).then_with(|| a.name.cmp(&b.name));
        dirs.sort_by(order);
        files.sort_by(order);
        (dirs, files)
    }

    fn visit_dir(&mut self, abs: PathBuf, id: NodeId, child_depth: u16) {
        let (dirs, files) = self.read_entries(&abs);
        let start = self.child_ids.len();
        let count = dirs.len() + files.len();
        self.child_ids.resize(start + count, NodeId(0));
        self.nodes[id.index()].children = start as u32..(start + count) as u32;
        let parent_path = self.nodes[id.index()].path.clone();
        let (mut notes, mut folders, mut rec_notes, mut rec_folders) = (0u32, 0u32, 0u32, 0u32);
        let mut newest = self.nodes[id.index()].modified;
        for (slot, (e, kind)) in dirs
            .into_iter()
            .map(|e| (e, NodeKind::Folder))
            .chain(files.into_iter().map(|e| (e, NodeKind::Note)))
            .enumerate()
        {
            let child = NodeId(self.nodes.len() as u32);
            self.child_ids[start + slot] = child;
            let path = parent_path.join_rel(&RelPath::from_canonical(e.name.clone()));
            let m = mtime(&e.meta);
            self.nodes.push(Node {
                path: path.clone(),
                name: e.name,
                kind,
                depth: child_depth,
                modified: m,
                size: e.meta.len(),
                direct_notes: 0,
                direct_folders: 0,
                recursive_notes: 0,
                recursive_folders: 0,
                newest_descendant: m,
                parent: Some(id),
                children: 0..0,
                subtree_end: child.0 + 1,
            });
            self.by_path.insert(path, child);
            match kind {
                NodeKind::Folder => {
                    self.visit_dir(e.abs, child, child_depth + 1);
                    let c = &self.nodes[child.index()];
                    folders += 1;
                    rec_folders += 1 + c.recursive_folders;
                    rec_notes += c.recursive_notes;
                    newest = newest.max(c.newest_descendant);
                }
                NodeKind::Note => {
                    notes += 1;
                    rec_notes += 1;
                    newest = newest.max(m);
                }
            }
        }
        let end = self.nodes.len() as u32;
        let n = &mut self.nodes[id.index()];
        n.direct_notes = notes;
        n.direct_folders = folders;
        n.recursive_notes = rec_notes;
        n.recursive_folders = rec_folders;
        n.newest_descendant = newest;
        n.subtree_end = end;
    }
}
