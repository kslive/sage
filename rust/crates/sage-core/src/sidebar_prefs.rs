//! Sidebar rules (`SidebarPrefs.swift`, `VaultModels.swift` FileNode, `UIModels.swift` highlight):
//! folders-first ordering by name or by modification date, recursive note counts, ancestors to expand,
//! status-slot / hover-ask visibility, and which node the sidebar highlights.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::SystemTime;

use crate::chat_model::ChatContext;
use crate::text::localized_case_insensitive_compare;

/// Sidebar sort (`sage.sidebar.sort`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum SidebarSort {
    #[default]
    Name,
    Modified,
}

impl SidebarSort {
    pub fn raw(self) -> &'static str {
        match self {
            SidebarSort::Name => "name",
            SidebarSort::Modified => "modified",
        }
    }

    pub fn from_raw(raw: &str) -> Option<SidebarSort> {
        match raw {
            "name" => Some(SidebarSort::Name),
            "modified" => Some(SidebarSort::Modified),
            _ => None,
        }
    }
}

/// What the sidebar ordering needs from a tree node (implemented by [`FileNode`]; `sage-vault` implements
/// it for `&sage_vault::Node`, whose `newest_descendant` is Swift's `effectiveModified`).
pub trait SidebarItem {
    fn sidebar_name(&self) -> &str;
    fn sidebar_is_folder(&self) -> bool;
    /// Newest modification date in the subtree (a file: its own mtime).
    fn sidebar_modified(&self) -> Option<SystemTime>;
}

/// `sortedFileNodes(_:by:)`: folders first, then files; inside each group by name (localized,
/// case-insensitive, A–Я) or by date (newest first, ties by name). Stable.
pub fn sorted_for_sidebar<T: SidebarItem>(
    items: impl IntoIterator<Item = T>,
    sort: SidebarSort,
) -> Vec<T> {
    let (mut dirs, mut files): (Vec<T>, Vec<T>) =
        items.into_iter().partition(|n| n.sidebar_is_folder());
    let by_name =
        |a: &T, b: &T| localized_case_insensitive_compare(a.sidebar_name(), b.sidebar_name());
    let cmp = |a: &T, b: &T| -> Ordering {
        match sort {
            SidebarSort::Name => by_name(a, b),
            SidebarSort::Modified => {
                let (l, r) = (a.sidebar_modified(), b.sidebar_modified());
                // `?? .distantPast`: a missing date sorts last.
                if l == r { by_name(a, b) } else { r.cmp(&l) }
            }
        }
    };
    dirs.sort_by(cmp);
    files.sort_by(cmp);
    dirs.extend(files);
    dirs
}

/// Vault tree node of 1.1.0 (`FileNode`): a folder or a `.md` note.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileNode {
    /// `url.path` unless given.
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub is_directory: bool,
    pub depth: usize,
    pub children: Vec<FileNode>,
    pub modified_at: Option<SystemTime>,
}

impl FileNode {
    /// `FileNode(name:url:isDirectory:depth:children:modifiedAt:)` with `id = path`.
    pub fn new(
        name: impl Into<String>,
        path: impl Into<PathBuf>,
        is_directory: bool,
        depth: usize,
    ) -> FileNode {
        let path = path.into();
        FileNode {
            id: path.to_string_lossy().into_owned(),
            name: name.into(),
            path,
            is_directory,
            depth,
            children: Vec::new(),
            modified_at: None,
        }
    }

    pub fn with_children(mut self, children: Vec<FileNode>) -> FileNode {
        self.children = children;
        self
    }

    pub fn with_modified(mut self, t: Option<SystemTime>) -> FileNode {
        self.modified_at = t;
        self
    }

    /// Flat list honouring expanded folders (`flattened(expanded:)`).
    pub fn flattened(&self, expanded: &HashSet<String>) -> Vec<&FileNode> {
        let mut out = vec![self];
        if self.is_directory && expanded.contains(&self.id) {
            for c in &self.children {
                out.extend(c.flattened(expanded));
            }
        }
        out
    }

    /// Recursive `.md` count (`mdCount`).
    pub fn md_count(&self) -> usize {
        self.children
            .iter()
            .map(|c| if c.is_directory { c.md_count() } else { 1 })
            .sum()
    }

    /// Children in display order (`sortedChildren(by:)`).
    pub fn sorted_children(&self, sort: SidebarSort) -> Vec<&FileNode> {
        sorted_for_sidebar(self.children.iter(), sort)
    }

    /// Newest mtime of the subtree (`effectiveModified`).
    pub fn effective_modified(&self) -> Option<SystemTime> {
        let mut best = self.modified_at;
        for c in &self.children {
            if let Some(t) = c.effective_modified() {
                best = Some(best.map_or(t, |b| b.max(t)));
            }
        }
        best
    }
}

impl SidebarItem for &FileNode {
    fn sidebar_name(&self) -> &str {
        &self.name
    }
    fn sidebar_is_folder(&self) -> bool {
        self.is_directory
    }
    fn sidebar_modified(&self) -> Option<SystemTime> {
        self.effective_modified()
    }
}

impl SidebarItem for FileNode {
    fn sidebar_name(&self) -> &str {
        &self.name
    }
    fn sidebar_is_folder(&self) -> bool {
        self.is_directory
    }
    fn sidebar_modified(&self) -> Option<SystemTime> {
        self.effective_modified()
    }
}

/// Ids of every ancestor folder of `id` (to expand so the node becomes visible); top level → empty;
/// the node itself is not included (`sidebarAncestorFolderIDs`). Innermost first.
pub fn sidebar_ancestor_folder_ids(id: &str, nodes: &[FileNode]) -> Vec<String> {
    fn walk(id: &str, items: &[FileNode], acc: &mut Vec<String>) -> bool {
        for n in items {
            if n.id == id {
                return true;
            }
            if n.is_directory && walk(id, &n.children, acc) {
                acc.push(n.id.clone());
                return true;
            }
        }
        false
    }
    let mut acc = Vec::new();
    walk(id, nodes, &mut acc);
    acc
}

/// Reserve the fixed status slot in a row (stable width across AI phases): a background task, or a
/// folder with a count (`sidebarReservesStatusSlot`).
pub fn sidebar_reserves_status_slot(has_task: bool, is_directory: bool, md_count: usize) -> bool {
    has_task || (is_directory && md_count > 0)
}

/// Show the ✦ «ask» button on hover — only without a task, so the task indicator stays clickable
/// (`sidebarShowsHoverAsk`).
pub fn sidebar_shows_hover_ask(hovering: bool, is_renaming: bool, has_task: bool) -> bool {
    hovering && !is_renaming && !has_task
}

/// Main sections (`AppView`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AppView {
    Editor,
    Chat,
    Settings,
}

/// Node to highlight: in chat the folder/file of the ACTIVE chat context (vault/selection → none),
/// otherwise the file open in the editor (`sidebarHighlightID`).
pub fn sidebar_highlight_id<'a>(
    view: AppView,
    chat_context: &'a ChatContext,
    editor_file: Option<&'a str>,
) -> Option<&'a str> {
    if view == AppView::Chat {
        return match chat_context {
            ChatContext::File { path, .. } | ChatContext::Folder { path, .. } => {
                Some(path.as_str())
            }
            ChatContext::Vault | ChatContext::Selection { .. } => None,
        };
    }
    editor_file
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    const ROOT: &str = "/V";

    fn file(rel: &str, modified: Option<u64>) -> FileNode {
        let name = rel.rsplit('/').next().unwrap();
        FileNode::new(name, format!("{ROOT}/{rel}"), false, 2)
            .with_modified(modified.map(|s| UNIX_EPOCH + Duration::from_secs(s)))
    }
    fn dir(rel: &str, kids: Vec<FileNode>) -> FileNode {
        let name = rel.rsplit('/').next().unwrap();
        FileNode::new(name, format!("{ROOT}/{rel}"), true, 1).with_children(kids)
    }
    fn names(v: Vec<&FileNode>) -> Vec<&str> {
        v.into_iter().map(|n| n.name.as_str()).collect()
    }

    // DomainTests.swift — FileNodeTests
    fn node(name: &str, is_dir: bool, kids: Vec<FileNode>) -> FileNode {
        FileNode::new(name, format!("/v/{name}"), is_dir, 0).with_children(kids)
    }

    #[test]
    fn test_flattened_collapsed() {
        let root = node(
            "root",
            true,
            vec![
                node("a", false, vec![]),
                node("sub", true, vec![node("b", false, vec![])]),
            ],
        );
        assert_eq!(names(root.flattened(&HashSet::new())), ["root"]);
    }

    #[test]
    fn test_flattened_expanded() {
        let sub = node("sub", true, vec![node("b", false, vec![])]);
        let root = node("root", true, vec![node("a", false, vec![]), sub.clone()]);
        let expanded: HashSet<String> = [root.id.clone(), sub.id.clone()].into();
        assert_eq!(names(root.flattened(&expanded)), ["root", "a", "sub", "b"]);
    }

    // RedesignFoundationTests.swift
    #[test]
    fn test_md_count_recursive() {
        let n = dir(
            "Reference",
            vec![
                file("Reference/a.md", None),
                file("Reference/b.md", None),
                dir(
                    "Reference/Sub",
                    vec![
                        file("Reference/Sub/c.md", None),
                        file("Reference/Sub/d.md", None),
                    ],
                ),
            ],
        );
        assert_eq!(n.md_count(), 4);
        assert_eq!(dir("Empty", vec![]).md_count(), 0);
    }

    #[test]
    fn test_sidebar_ancestor_folder_ids() {
        let leaf = file("Reference/Sub/c.md", None);
        let sub = dir("Reference/Sub", vec![leaf.clone()]);
        let reference = dir("Reference", vec![sub.clone()]);
        let tree = vec![
            reference.clone(),
            dir("Other", vec![file("Other/x.md", None)]),
        ];
        let got: HashSet<String> = sidebar_ancestor_folder_ids(&leaf.id, &tree)
            .into_iter()
            .collect();
        assert_eq!(got, [reference.id.clone(), sub.id.clone()].into());
        assert!(sidebar_ancestor_folder_ids(&reference.id, &tree).is_empty());
        assert!(sidebar_ancestor_folder_ids("/nope", &tree).is_empty());
    }

    #[test]
    fn test_sidebar_reserves_status_slot() {
        assert!(sidebar_reserves_status_slot(true, false, 0));
        assert!(sidebar_reserves_status_slot(false, true, 3));
        assert!(!sidebar_reserves_status_slot(false, false, 0));
        assert!(!sidebar_reserves_status_slot(false, true, 0));
    }

    #[test]
    fn test_sidebar_shows_hover_ask() {
        assert!(sidebar_shows_hover_ask(true, false, false));
        assert!(!sidebar_shows_hover_ask(true, false, true));
        assert!(!sidebar_shows_hover_ask(false, false, false));
        assert!(!sidebar_shows_hover_ask(true, true, false));
    }

    #[test]
    fn test_sort_by_name_dirs_first() {
        let n = dir(
            "R",
            vec![
                file("zebra.md", None),
                dir("R/Beta", vec![]),
                file("alpha.md", None),
                dir("R/Alpha", vec![]),
            ],
        );
        assert_eq!(
            names(n.sorted_children(SidebarSort::Name)),
            ["Alpha", "Beta", "alpha.md", "zebra.md"]
        );
    }

    #[test]
    fn test_sort_by_modified_newest_first() {
        let n = dir(
            "R",
            vec![
                file("old.md", Some(1000)),
                file("new.md", Some(3000)),
                file("mid.md", Some(2000)),
            ],
        );
        assert_eq!(
            names(n.sorted_children(SidebarSort::Modified)),
            ["new.md", "mid.md", "old.md"]
        );
    }

    #[test]
    fn test_sort_by_modified_folders_use_subtree_date() {
        let n = dir(
            "R",
            vec![
                dir("R/Old", vec![file("R/Old/a.md", Some(1000))]),
                dir("R/New", vec![file("R/New/b.md", Some(3000))]),
            ],
        );
        assert_eq!(
            names(n.sorted_children(SidebarSort::Modified)),
            ["New", "Old"]
        );
    }

    #[test]
    fn missing_dates_sort_last_and_ties_by_name() {
        let n = dir(
            "R",
            vec![
                file("b.md", None),
                file("a.md", Some(5)),
                file("c.md", Some(5)),
            ],
        );
        assert_eq!(
            names(n.sorted_children(SidebarSort::Modified)),
            ["a.md", "c.md", "b.md"]
        );
    }

    // DomainTests.swift — SidebarHighlightTests
    #[test]
    fn test_editor_view_highlights_open_file() {
        let folder = ChatContext::Folder {
            name: "F".into(),
            file_count: 3,
            path: "/v/F".into(),
        };
        assert_eq!(
            sidebar_highlight_id(AppView::Editor, &ChatContext::Vault, Some("/v/a.md")),
            Some("/v/a.md")
        );
        assert_eq!(
            sidebar_highlight_id(AppView::Editor, &folder, Some("/v/a.md")),
            Some("/v/a.md")
        );
    }

    #[test]
    fn test_chat_view_highlights_context_not_editor_file() {
        let folder = ChatContext::Folder {
            name: "F".into(),
            file_count: 3,
            path: "/v/F".into(),
        };
        let file = ChatContext::File {
            name: "a".into(),
            path: "/v/a.md".into(),
        };
        assert_eq!(
            sidebar_highlight_id(AppView::Chat, &folder, Some("/v/old.md")),
            Some("/v/F")
        );
        assert_eq!(
            sidebar_highlight_id(AppView::Chat, &file, Some("/v/old.md")),
            Some("/v/a.md")
        );
    }

    #[test]
    fn test_chat_vault_or_selection_highlights_nothing() {
        assert_eq!(
            sidebar_highlight_id(AppView::Chat, &ChatContext::Vault, Some("/v/old.md")),
            None
        );
        let sel = ChatContext::Selection {
            file_name: "a.md".into(),
        };
        assert_eq!(
            sidebar_highlight_id(AppView::Chat, &sel, Some("/v/old.md")),
            None
        );
    }
}
