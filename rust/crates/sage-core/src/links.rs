//! Link rules of 1.1.0:
//! - [`resolve_note_link`]: a click on a link in a chat answer (`ChatView.handleChatLink`/`resolveNote`)
//!   or in the editor (`EditorView.handleLink`): http/https/mailto open externally; otherwise the
//!   normalized target is tried relative to the vault root (and, in the editor, the open note's folder),
//!   with and without `.md`, then by file name anywhere in the vault.
//! - [`NoteResolver`]: `AILinkResolver.swift` — resolving a note named by the model against the vault
//!   tree (aliases «эта заметка» → current note, full path, leaf, fuzzy), plus `matchingNotes`,
//!   `mdPath`, `firstLine`.
//!
//! [`resolve_note_link`] touches the file system (existence checks, a directory walk on a miss): call it
//! off the main thread.

use std::fs;
use std::path::{Path, PathBuf};

use crate::formatting::{join_standardized, normalized_link_target, without_md_extension};
use crate::sidebar_prefs::FileNode;
use crate::text::{localized_case_insensitive_eq, removing_percent_encoding, trim_ws, trim_ws_nl};

/// Where a clicked link goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    /// http/https/mailto: open with the system (the original href).
    External(String),
    /// A file inside (or relative to) the vault.
    Note(PathBuf),
    /// Nothing matched (1.1.0 silently ignored the click).
    NotFound,
}

/// URL scheme of `href` per RFC 3986 (`URL(string:)?.scheme`), lowercased.
fn scheme(href: &str) -> Option<String> {
    let colon = href.find(':')?;
    let s = &href[..colon];
    let mut chars = s.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
    .then(|| s.to_ascii_lowercase())
}

/// Resolves a clicked link. `current` = the note open in the editor (`None` for chat answers, which
/// only resolve against the vault root).
pub fn resolve_note_link(href: &str, vault: &Path, current: Option<&Path>) -> LinkTarget {
    if matches!(scheme(href).as_deref(), Some("http" | "https" | "mailto")) {
        return LinkTarget::External(href.to_owned());
    }
    let decoded = normalized_link_target(href);
    let mut bases: Vec<&Path> = vec![vault];
    if let Some(dir) = current.and_then(Path::parent) {
        bases.push(dir);
    }
    for base in bases {
        let cand = join_standardized(base, &decoded);
        if cand.exists() {
            return LinkTarget::Note(cand);
        }
        if cand.extension().is_none() {
            let with_md = cand.with_extension("md");
            if with_md.exists() {
                return LinkTarget::Note(with_md);
            }
        }
    }
    let leaf = Path::new(&decoded)
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if !leaf.is_empty()
        && let Some(found) = find_md_by_stem(vault, &leaf)
    {
        return LinkTarget::Note(found);
    }
    LinkTarget::NotFound
}

/// Pre-order walk (like `FileManager.enumerator`, hidden entries included) for the first `*.md` whose
/// lowercased stem equals `leaf`.
fn find_md_by_stem(dir: &Path, leaf: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if path.extension().is_some_and(|e| e == "md")
            && path
                .file_stem()
                .is_some_and(|s| s.to_string_lossy().to_lowercase() == leaf)
        {
            return Some(path);
        }
        if kind.is_dir()
            && let Some(found) = find_md_by_stem(&path, leaf)
        {
            return Some(found);
        }
    }
    None
}

/// Phrases that mean "the open note" (`AILinkResolver.resolveNote` aliases).
const CURRENT_NOTE_ALIASES: [&str; 14] = [
    "this note",
    "current note",
    "the note",
    "this file",
    "open note",
    "эта заметка",
    "эту заметку",
    "этой заметке",
    "данная заметка",
    "данную заметку",
    "данной заметке",
    "текущая заметка",
    "текущую заметку",
    "этот файл",
];

/// Tree-based note resolution (`AILinkResolver`).
#[derive(Clone, Copy, Debug)]
pub struct NoteResolver<'a> {
    pub tree: Option<&'a FileNode>,
    pub current: Option<&'a Path>,
}

impl<'a> NoteResolver<'a> {
    pub fn new(tree: Option<&'a FileNode>, current: Option<&'a Path>) -> Self {
        NoteResolver { tree, current }
    }

    /// Path for a Markdown link: wrapped in `<…>` when it contains a space (`mdPath`).
    pub fn md_path(rel: &str) -> String {
        if rel.contains(' ') {
            format!("<{rel}>")
        } else {
            rel.to_owned()
        }
    }

    /// First non-empty line without leading/trailing `#>*-` and spaces, ≤ 90 chars (`firstLine`).
    pub fn first_line(text: &str) -> String {
        for raw in text.split('\n').filter(|l| !l.is_empty()) {
            let line = raw.trim_matches(|c: char| {
                matches!(c, '#' | '>' | '*' | '-') || crate::text::is_swift_whitespace(c)
            });
            if !line.is_empty() {
                return line.chars().take(90).collect();
            }
        }
        String::new()
    }

    /// Resolves a target named by the model: current-note aliases, then the exact full path, the leaf
    /// name, and finally a substring match (`resolveNote`).
    pub fn resolve_note(&self, target: &str) -> Option<PathBuf> {
        let low = trim_ws_nl(&target.to_lowercase()).to_owned();
        if let Some(current) = self.current
            && CURRENT_NOTE_ALIASES.iter().any(|a| low.contains(a))
        {
            return Some(current.to_path_buf());
        }
        let cleaned = target.trim_matches(|c| c == '<' || c == '>' || c == ' ');
        let cleaned = removing_percent_encoding(cleaned).unwrap_or_else(|| cleaned.to_owned());
        let wanted = without_md_extension(&cleaned);
        if wanted.contains('/')
            && let Some(n) = Self::find_node(self.tree, false, wanted)
        {
            return Some(n.path.clone());
        }
        let leaf = if wanted.contains('/') {
            wanted.split('/').rfind(|s| !s.is_empty()).unwrap_or("")
        } else {
            wanted
        };
        if let Some(n) = Self::find_node(self.tree, false, leaf) {
            return Some(n.path.clone());
        }
        Self::find_note_containing(&leaf.to_lowercase(), self.tree)
    }

    fn base(n: &FileNode) -> &str {
        if n.is_directory {
            &n.name
        } else {
            without_md_extension(&n.name)
        }
    }

    /// Node by name or by `/`-separated segments (`findNode(in:isDir:name:)`).
    pub fn find_node(node: Option<&'a FileNode>, is_dir: bool, name: &str) -> Option<&'a FileNode> {
        let node = node?;
        let parts: Vec<&str> = name.split('/').filter(|s| !s.is_empty()).collect();
        if parts.len() > 1 {
            let mut cur = Some(node);
            for (i, seg) in parts.iter().enumerate() {
                let want_dir = if i < parts.len() - 1 { true } else { is_dir };
                cur = Self::direct_child(cur, want_dir, seg);
                cur?;
            }
            return cur;
        }
        for child in &node.children {
            if child.is_directory == is_dir
                && localized_case_insensitive_eq(Self::base(child), name)
            {
                return Some(child);
            }
            if child.is_directory
                && let Some(found) = Self::find_node(Some(child), is_dir, name)
            {
                return Some(found);
            }
        }
        None
    }

    /// Direct child by name, no recursion (`directChild(of:isDir:name:)`).
    pub fn direct_child(
        node: Option<&'a FileNode>,
        is_dir: bool,
        name: &str,
    ) -> Option<&'a FileNode> {
        let target = without_md_extension(name);
        node?.children.iter().find(|c| {
            c.is_directory == is_dir && localized_case_insensitive_eq(Self::base(c), target)
        })
    }

    /// First note whose lowercased name (without `.md`) contains `q` (`findNoteContaining`).
    pub fn find_note_containing(q: &str, node: Option<&FileNode>) -> Option<PathBuf> {
        let node = node?;
        if q.is_empty() {
            return None;
        }
        for child in &node.children {
            if !child.is_directory && without_md_extension(&child.name).to_lowercase().contains(q) {
                return Some(child.path.clone());
            }
            if child.is_directory
                && let Some(found) = Self::find_note_containing(q, Some(child))
            {
                return Some(found);
            }
        }
        None
    }

    /// Notes for a bulk operation: every note under a folder named by `q` («Notes», «Notes/», «Notes/*.md»),
    /// else notes whose name equals/contains it (`matchingNotes`).
    pub fn matching_notes(q: &str, tree: Option<&FileNode>) -> Vec<PathBuf> {
        let lower = q.to_lowercase();
        let mut s = trim_ws(&lower);
        if let Some(slash) = s.find('/') {
            s = &s[..slash];
        }
        let s = s.replace('*', "").replace(".md", "");
        let s = s.trim_matches(|c| matches!(c, '.' | ' ' | '/' | '"' | '\''));
        if s.is_empty() {
            return Vec::new();
        }
        fn collect(n: &FileNode, out: &mut Vec<PathBuf>) {
            for c in &n.children {
                if c.is_directory {
                    collect(c, out)
                } else {
                    out.push(c.path.clone())
                }
            }
        }
        let mut out = Vec::new();
        if let Some(folder) = NoteResolver::find_node(tree, true, s) {
            collect(folder, &mut out);
            return out;
        }
        fn walk(n: &FileNode, s: &str, out: &mut Vec<PathBuf>) {
            for c in &n.children {
                if c.is_directory {
                    walk(c, s, out);
                } else {
                    let base = without_md_extension(&c.name).to_lowercase();
                    if base == s || base.contains(s) {
                        out.push(c.path.clone());
                    }
                }
            }
        }
        if let Some(t) = tree {
            walk(t, s, &mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    //! Port of `App/Tests/AILinkResolverTests.swift` (10 tests) + chat/editor link clicks.
    use super::*;
    use std::collections::HashSet;

    const ROOT: &str = "/vault";

    fn file(rel: &str) -> FileNode {
        FileNode::new(
            rel.rsplit('/').next().unwrap(),
            format!("{ROOT}/{rel}"),
            false,
            2,
        )
    }
    fn dir(rel: &str, kids: Vec<FileNode>) -> FileNode {
        FileNode::new(
            rel.rsplit('/').next().unwrap(),
            format!("{ROOT}/{rel}"),
            true,
            1,
        )
        .with_children(kids)
    }
    /// vault/ { Projects/{roadmap.md, Картинка пример.md}, Notes/{roadmap.md, todo.md}, A/B/{C.md}, readme.md }
    fn tree() -> FileNode {
        FileNode::new("vault", ROOT, true, 0).with_children(vec![
            dir(
                "Projects",
                vec![
                    file("Projects/roadmap.md"),
                    file("Projects/Картинка пример.md"),
                ],
            ),
            dir(
                "Notes",
                vec![file("Notes/roadmap.md"), file("Notes/todo.md")],
            ),
            dir("A", vec![dir("A/B", vec![file("A/B/C.md")])]),
            file("readme.md"),
        ])
    }
    fn p(rel: &str) -> PathBuf {
        PathBuf::from(format!("{ROOT}/{rel}"))
    }

    #[test]
    fn test_resolve_full_path_beats_leaf() {
        let t = tree();
        assert_eq!(
            NoteResolver::new(Some(&t), None).resolve_note("Projects/roadmap"),
            Some(p("Projects/roadmap.md"))
        );
    }

    #[test]
    fn test_resolve_leaf_then_fuzzy() {
        let t = tree();
        let r = NoteResolver::new(Some(&t), None);
        assert_eq!(r.resolve_note("todo"), Some(p("Notes/todo.md")));
        assert_eq!(
            r.resolve_note("картинк"),
            Some(p("Projects/Картинка пример.md"))
        );
    }

    #[test]
    fn test_resolve_alias_uses_current() {
        let t = tree();
        let current = p("open.md");
        let r = NoteResolver::new(Some(&t), Some(&current));
        assert_eq!(r.resolve_note("эту заметку"), Some(current.clone()));
        assert_eq!(r.resolve_note("this note"), Some(current.clone()));
    }

    #[test]
    fn test_resolve_strips_angle_brackets_percent_and_md() {
        let t = tree();
        let r = NoteResolver::new(Some(&t), None);
        let want = p("Projects/Картинка пример.md");
        assert_eq!(
            r.resolve_note("<Projects/Картинка пример.md>"),
            Some(want.clone())
        );
        assert_eq!(r.resolve_note("Projects/Картинка%20пример"), Some(want));
    }

    #[test]
    fn test_resolve_nested_dir_vs_file() {
        let t = tree();
        assert_eq!(
            NoteResolver::new(Some(&t), None).resolve_note("A/B/C"),
            Some(p("A/B/C.md"))
        );
    }

    #[test]
    fn test_resolve_unknown_returns_nil() {
        let t = tree();
        assert_eq!(
            NoteResolver::new(Some(&t), None).resolve_note("несуществующая"),
            None
        );
    }

    #[test]
    fn test_find_node_by_segments_dir_and_file() {
        let t = tree();
        assert_eq!(
            NoteResolver::find_node(Some(&t), true, "Notes").map(|n| n.name.as_str()),
            Some("Notes")
        );
        assert_eq!(
            NoteResolver::find_node(Some(&t), false, "Projects/roadmap").map(|n| n.name.as_str()),
            Some("roadmap.md")
        );
        assert!(NoteResolver::find_node(Some(&t), false, "A/B").is_none());
    }

    #[test]
    fn test_matching_notes_by_folder_and_name() {
        let t = tree();
        let names = |v: Vec<PathBuf>| -> Vec<String> {
            v.into_iter()
                .map(|x| x.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };
        let set: HashSet<String> = names(NoteResolver::matching_notes("Notes", Some(&t)))
            .into_iter()
            .collect();
        assert_eq!(set, ["roadmap.md".to_owned(), "todo.md".to_owned()].into());
        assert_eq!(
            names(NoteResolver::matching_notes("todo", Some(&t))),
            ["todo.md"]
        );
        assert_eq!(
            NoteResolver::matching_notes("Notes/*.md", Some(&t)).len(),
            2
        );
    }

    #[test]
    fn test_md_path_wraps_spaces() {
        assert_eq!(NoteResolver::md_path("Notes/todo.md"), "Notes/todo.md");
        assert_eq!(
            NoteResolver::md_path("Моя папка/файл.md"),
            "<Моя папка/файл.md>"
        );
    }

    #[test]
    fn test_first_line_strips_markers() {
        assert_eq!(NoteResolver::first_line("# Заголовок\nтело"), "Заголовок");
        assert_eq!(NoteResolver::first_line("\n\n- пункт\nдальше"), "пункт");
        assert_eq!(NoteResolver::first_line(""), "");
    }

    #[test]
    fn click_rules_chat_and_editor() {
        let vault = tempfile::tempdir().unwrap();
        let v = vault.path().canonicalize().unwrap();
        fs::create_dir_all(v.join("Helpers")).unwrap();
        fs::create_dir_all(v.join("Deep/Er")).unwrap();
        fs::write(v.join("Helpers/A B.md"), "x").unwrap();
        fs::write(v.join("Helpers/sibling.md"), "x").unwrap();
        fs::write(v.join("Deep/Er/Target.md"), "x").unwrap();

        assert_eq!(
            resolve_note_link("https://example.com/a", &v, None),
            LinkTarget::External("https://example.com/a".into())
        );
        assert_eq!(
            resolve_note_link("MAILTO:x@y.z", &v, None),
            LinkTarget::External("MAILTO:x@y.z".into())
        );
        // Percent-encoded and <…>-wrapped targets, with and without `.md`.
        assert_eq!(
            resolve_note_link("Helpers/A%20B.md", &v, None),
            LinkTarget::Note(v.join("Helpers/A B.md"))
        );
        assert_eq!(
            resolve_note_link("<Helpers/A B>", &v, None),
            LinkTarget::Note(v.join("Helpers/A B.md"))
        );
        // Relative to the open note's folder: editor only.
        let current = v.join("Helpers/A B.md");
        assert_eq!(
            resolve_note_link("sibling", &v, Some(&current)),
            LinkTarget::Note(v.join("Helpers/sibling.md"))
        );
        // Leaf fallback anywhere in the vault (case-insensitive) — chat finds it too.
        assert_eq!(
            resolve_note_link("target.md", &v, None),
            LinkTarget::Note(v.join("Deep/Er/Target.md"))
        );
        assert_eq!(
            resolve_note_link("sibling", &v, None),
            LinkTarget::Note(v.join("Helpers/sibling.md"))
        );
        assert_eq!(resolve_note_link("missing", &v, None), LinkTarget::NotFound);
    }
}
