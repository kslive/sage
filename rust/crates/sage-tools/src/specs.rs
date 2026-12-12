//! The standard tool catalog. Names are final (`ARCHITECTURE.md` §6.5); semantics `specs/02` C3/C4.

use std::sync::LazyLock;

use serde_json::{Value, json};

use crate::types::{Intent, ToolClass, ToolSpec};

/// Default/maximum page sizes.
pub const LIST_LIMIT: usize = 50;
pub const LIST_MAX: usize = 200;
pub const READ_LINES: usize = 200;
pub const READ_MAX_LINES: usize = 500;
/// A `read` page never exceeds this many characters (explicit `truncated` + next offset).
pub const READ_MAX_CHARS: usize = 16_000;
pub const SEARCH_LIMIT: usize = 10;
pub const SEARCH_MAX: usize = 50;
pub const DATE_LIMIT: usize = 50;
pub const TREE_DEPTH: usize = 2;
pub const TREE_MAX_DEPTH: usize = 6;
pub const TREE_LINES: usize = 150;
pub const TREE_MAX_LINES: usize = 400;
/// More items than this in one move/delete → confirmation (spec 06 §10: bulk > 5).
pub const BULK_LIMIT: usize = 5;
/// Largest note a tool may write.
pub const MAX_WRITE_BYTES: usize = 2 * 1024 * 1024;

fn obj(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required, "additionalProperties": false})
}

fn s(desc: &str) -> Value {
    json!({"type": "string", "description": desc})
}

fn int(desc: &str, min: i64, max: Option<i64>) -> Value {
    let mut v = json!({"type": "integer", "description": desc, "minimum": min});
    if let Some(m) = max {
        v["maximum"] = json!(m);
    }
    v
}

fn boolean(desc: &str) -> Value {
    json!({"type": "boolean", "description": desc})
}

fn en(desc: &str, values: &[&str]) -> Value {
    json!({"type": "string", "description": desc, "enum": values})
}

fn strings(desc: &str) -> Value {
    json!({"type": "array", "items": {"type": "string"}, "description": desc})
}

const PATH_NOTE: &str = "Note path relative to the vault root (e.g. \"Folder/Note.md\"), or relative to the current folder, or a unique note name";
const PATH_FOLDER: &str = "Folder path relative to the vault root, or relative to the current folder; \".\" = current folder, \"/\" = vault root";

static CATALOG: LazyLock<Vec<ToolSpec>> = LazyLock::new(build);

/// Every tool, in a fixed order.
pub fn catalog() -> &'static [ToolSpec] {
    &CATALOG
}

pub fn spec(name: &str) -> Option<&'static ToolSpec> {
    CATALOG.iter().find(|s| s.name == name)
}

fn build() -> Vec<ToolSpec> {
    use Intent::{Date, Delete, History, Meta, Navigate, Organize, Search};
    use ToolClass::*;
    vec![
        ToolSpec {
            name: "get_context",
            class: Read,
            summary: "Where the user is now: vault, current folder with its contents, current note, date.",
            description: "Returns the workspace: vault name, current folder (cwd) with its direct contents and counts, ancestors, top-level folders, the open note, selection, chat scope, date/time with timezone and language. Call it when unsure where you are.",
            params: obj(json!({}), &[]),
            path_params: &[],
            new_path_params: &[],
            intents: &[Navigate],
        },
        ToolSpec {
            name: "list",
            class: Read,
            summary: "List a folder's direct contents (no path = current folder).",
            description: "Lists the contents of a folder: direct subfolders and notes with their paths, sizes, dates and counts (direct vs recursive). Without `path` it lists the CURRENT folder (not the vault root). Use `recursive: true` (or `depth`) to include deeper levels. Paged with `offset`/`limit` (`has_more`, `next_offset`).",
            params: obj(
                json!({
                    "path": s(PATH_FOLDER),
                    "depth": int("Levels to include (1 = direct children)", 1, Some(8)),
                    "recursive": boolean("Include every level below"),
                    "sort": en("Order: name (folders first) or modified (newest first)", &["name", "modified"]),
                    "kind": en("Only folders, only notes, or all", &["all", "folders", "notes"]),
                    "offset": int("Skip this many entries (from next_offset)", 0, None),
                    "limit": int("Max entries (default 50)", 1, Some(LIST_MAX as i64)),
                }),
                &[],
            ),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[Navigate],
        },
        ToolSpec {
            name: "tree",
            class: Read,
            summary: "Show a folder as an indented tree (bounded depth).",
            description: "Shows the subtree of a folder (default: current folder) as an indented outline with note counts, up to `max_depth` levels and `limit` lines; cut parts are marked \"… N more\".",
            params: obj(
                json!({
                    "path": s(PATH_FOLDER),
                    "max_depth": int("Levels (default 2)", 1, Some(TREE_MAX_DEPTH as i64)),
                    "limit": int("Max lines (default 150)", 10, Some(TREE_MAX_LINES as i64)),
                }),
                &[],
            ),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[Navigate],
        },
        ToolSpec {
            name: "read",
            class: Read,
            summary: "Read a note (paged by lines).",
            description: "Reads a note with line numbers (the numbers are not part of the text). Long notes are paged: the result says `total_lines`, `truncated` and the `offset_line` to continue with; nothing is cut silently. Also returns the parsed frontmatter and the `etag` (pass it to edit as `expected_etag`).",
            params: obj(
                json!({
                    "path": s(PATH_NOTE),
                    "offset_line": int("First line to return (1-based, default 1)", 1, None),
                    "line_prefix": s("Start at a unique paragraph label at the start of a line, ignoring Markdown emphasis and headings. Instead of offset_line."),
                    "limit_lines": int("Lines to return (default 200)", 1, Some(READ_MAX_LINES as i64)),
                }),
                &["path"],
            ),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[Intent::Read],
        },
        ToolSpec {
            name: "search",
            class: Read,
            summary: "Find notes by words (any form, ru/en), optionally in a folder.",
            description: "Full-text search over note titles, headings, tags and text with Russian/English word forms (\"встречи\" finds \"встреча\"). Results are ranked: path, title, snippet with the matches, date. `mode`: fts (words), regex (pattern over the text), title (titles only). Filter by folder `path`, `tags`, `date_from`/`date_to` (YYYY-MM-DD). Without `path` it searches the chat scope (if the chat is scoped to a folder) or the whole vault.",
            params: obj(
                json!({
                    "query": s("Words to find (or a regex in regex mode)"),
                    "path": s("Only in this folder (relative path); \"/\" = whole vault"),
                    "mode": en("fts (default), regex, title", &["fts", "regex", "title"]),
                    "tags": strings("Only notes with all these tags"),
                    "date_from": s("YYYY-MM-DD"),
                    "date_to": s("YYYY-MM-DD"),
                    "offset": int("Skip this many results", 0, None),
                    "limit": int("Max results (default 10)", 1, Some(SEARCH_MAX as i64)),
                }),
                &["query"],
            ),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[Search],
        },
        ToolSpec {
            name: "find_by_date",
            class: Read,
            summary: "Notes of a day/period (\"вчера\", \"за ноябрь\", 2026-12-11), optionally in a folder.",
            description: "Finds notes dated in a day or a period. A note's date is the date in its file name (or its dated parent folder), else frontmatter `date`, else the day it was modified. `date` accepts YYYY-MM-DD, DD.MM.YYYY, YYYY-MM, or words like \"today\", \"yesterday\", \"вчера\", \"на прошлой неделе\", \"за ноябрь\", \"last 7 days\"; or give `from`/`to`. Newest first.",
            params: obj(
                json!({
                    "date": s("A day or period: 2026-12-11, 2026-11, вчера, yesterday, за ноябрь, last week"),
                    "from": s("Range start YYYY-MM-DD (with `to`)"),
                    "to": s("Range end YYYY-MM-DD"),
                    "path": s("Only in this folder (relative path)"),
                    "offset": int("Skip this many results", 0, None),
                    "limit": int("Max results (default 50)", 1, Some(200)),
                }),
                &[],
            ),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[Date],
        },
        ToolSpec {
            name: "links",
            class: Read,
            summary: "Links from and to a note.",
            description: "Outgoing links (markdown links and [[wikilinks]], resolved to paths; broken ones marked) and incoming links (notes that link to this note).",
            params: obj(json!({"path": s(PATH_NOTE)}), &["path"]),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[Meta],
        },
        ToolSpec {
            name: "tags",
            class: Read,
            summary: "All tags with note counts (optionally in a folder).",
            description: "Tags used in notes (frontmatter `tags` and inline #tags) with the number of notes, most used first; optionally only under a folder.",
            params: obj(json!({"path": s(PATH_FOLDER), "limit": int("Max tags (default 100)", 1, Some(500)),
                "offset": int("Tags to skip for the next page", 0, None)}), &[]),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[Meta],
        },
        ToolSpec {
            name: "notes_with_tag",
            class: Read,
            summary: "Notes having a tag.",
            description: "Notes carrying a tag (case-insensitive, with or without #), optionally under a folder; paged.",
            params: obj(
                json!({
                    "tag": s("Tag, e.g. \"work\" or \"#work\""),
                    "path": s(PATH_FOLDER),
                    "offset": int("Skip this many notes", 0, None),
                    "limit": int("Max notes (default 50)", 1, Some(LIST_MAX as i64)),
                }),
                &["tag"],
            ),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[Meta],
        },
        ToolSpec {
            name: "frontmatter",
            class: Read,
            summary: "A note's frontmatter (YAML properties).",
            description: "Returns the parsed YAML frontmatter of a note (properties such as tags, date, status).",
            params: obj(json!({"path": s(PATH_NOTE)}), &["path"]),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[Meta, Intent::Read],
        },
        ToolSpec {
            name: "git_log",
            class: Read,
            summary: "Git history (commits) of the vault or of a note.",
            description: "Recent git commits of the vault (or only those touching a note/folder): hash, date, author, subject. Only when the vault is a git repository.",
            params: obj(json!({"path": s("Note or folder path (optional)"), "limit": int("Max commits (default 20)", 1, Some(100))}), &[]),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[History],
        },
        ToolSpec {
            name: "git_diff",
            class: Read,
            summary: "What changed in a note (uncommitted, or since a commit).",
            description: "Unified diff of a note: uncommitted changes, or changes since `rev` (a commit hash from git_log).",
            params: obj(json!({"path": s(PATH_NOTE), "rev": s("Commit hash (optional)")}), &["path"]),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[History],
        },
        ToolSpec {
            name: "git_show",
            class: Read,
            summary: "A note's content at a past commit.",
            description: "The full text of a note as it was at commit `rev` (from git_log).",
            params: obj(json!({"path": s(PATH_NOTE), "rev": s("Commit hash")}), &["path", "rev"]),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[History],
        },
        ToolSpec {
            name: "create_note",
            class: Write,
            summary: "Create a new note (fails if it exists).",
            description: "Creates a note at `path` (relative to the vault root or the current folder; \".md\" is added if missing) with `content` (Markdown) and optional `frontmatter` properties. Fails if the note exists unless `unique: true` (then a free name like \"Name 2.md\" is used). Missing folders are an error unless `create_parents: true`.",
            params: obj(
                json!({
                    "path": s("New note path, e.g. \"Work/Ideas.md\" or \"Ideas\" (current folder)"),
                    "content": s("Markdown text"),
                    "frontmatter": {"type": "object", "description": "YAML properties to set, e.g. {\"tags\": [\"work\"]}"},
                    "unique": boolean("Pick a free name instead of failing when the note exists"),
                    "create_parents": boolean("Create missing folders"),
                }),
                &["path"],
            ),
            path_params: &[],
            new_path_params: &["path"],
            intents: &[Intent::Write],
        },
        ToolSpec {
            name: "edit",
            class: Write,
            summary: "Change text in a note: replace exact old text with new text.",
            description: "Edits a note with anchored replacements: each `{old, new}` replaces the exact `old` text (must occur exactly once — include enough surrounding text) with `new`; the rest of the note is untouched. Read the note first and copy `old` exactly (without line numbers). If `old` occurs several times, the error lists every occurrence with its line number: call again with the same item plus `line` (that line number from the list or from read) to pick one. To rewrite the WHOLE note use `replace_all: true` with `content` and `expected_etag` (the user confirms). `expected_etag` (from read) rejects the edit if the note changed meanwhile.",
            params: obj(
                json!({
                    "path": s(PATH_NOTE),
                    "edits": {
                        "type": "array",
                        "description": "Replacements, applied in order",
                        "items": obj(
                            json!({
                                "old": s("Exact existing text"),
                                "new": s("Replacement text"),
                                "line": {"type": "integer", "minimum": 1, "description": "Only when `old` occurs several times: line number of the occurrence to change (as in read)"},
                                "occurrence": {"type": "integer", "minimum": 1, "description": "Only when `old` occurs several times: which occurrence to change (1 = first)"},
                            }),
                            &["old", "new"],
                        ),
                    },
                    "replace_all": boolean("Replace the whole note with `content` (needs expected_etag; asks the user)"),
                    "content": s("New full text (only with replace_all)"),
                    "expected_etag": s("etag from read"),
                }),
                &["path"],
            ),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[Intent::Write],
        },
        ToolSpec {
            name: "append",
            class: Write,
            summary: "Add text to the end of a note (or of a section).",
            description: "Appends Markdown `content` at the end of a note, or at the end of the section under the heading `under_heading`.",
            params: obj(
                json!({
                    "path": s(PATH_NOTE),
                    "content": s("Markdown text to add"),
                    "under_heading": s("Heading text (without #) whose section gets the text"),
                }),
                &["path", "content"],
            ),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[Intent::Write],
        },
        ToolSpec {
            name: "set_frontmatter",
            class: Write,
            summary: "Set or remove YAML properties of a note.",
            description: "Updates the note's YAML frontmatter: each key of `patch` is set (null removes it); other properties and the body stay unchanged. Creates the frontmatter block if missing.",
            params: obj(
                json!({
                    "path": s(PATH_NOTE),
                    "patch": {"type": "object", "description": "Properties to set; null removes, e.g. {\"status\": \"done\", \"draft\": null}"},
                }),
                &["path", "patch"],
            ),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[Intent::Write],
        },
        ToolSpec {
            name: "add_tag",
            class: Write,
            summary: "Add a tag to a note.",
            description: "Adds a tag to the note's frontmatter `tags` list (no-op if present).",
            params: obj(json!({"path": s(PATH_NOTE), "tag": s("Tag without #")}), &["path", "tag"]),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[Intent::Write],
        },
        ToolSpec {
            name: "remove_tag",
            class: Write,
            summary: "Remove a tag from a note.",
            description: "Removes a tag from the note's frontmatter `tags` and its inline #tag occurrences.",
            params: obj(json!({"path": s(PATH_NOTE), "tag": s("Tag without #")}), &["path", "tag"]),
            path_params: &["path"],
            new_path_params: &[],
            intents: &[Intent::Write],
        },
        ToolSpec {
            name: "create_folder",
            class: Write,
            summary: "Create a folder.",
            description: "Creates a folder at `path` (relative to the vault root or the current folder). Fails if it exists; missing parent folders need `create_parents: true`.",
            params: obj(json!({"path": s("New folder path"), "create_parents": boolean("Create missing parent folders")}), &["path"]),
            path_params: &[],
            new_path_params: &["path"],
            intents: &[Intent::Write, Organize],
        },
        ToolSpec {
            name: "move",
            class: Write,
            summary: "Move notes/folders into another folder.",
            description: "Moves a note or folder (`path`), or several (`paths`), into the folder `to_folder`; the moved items keep their names (to change a name use rename). `to_folder` is a folder path such as \"Archive\" or \"Work/Old\", never a note or .md path. Fails when the folder is missing unless `create_parents: true`, or when the name is taken there. Folders and more than 5 items need the user's confirmation. `update_links: true` rewrites links pointing to the moved notes.",
            params: obj(
                json!({
                    "path": s("Note or folder to move"),
                    "paths": strings("Several notes/folders to move"),
                    "to_folder": s("Destination FOLDER path, e.g. \"Archive\" (not a .md note path); \"/\" = vault root"),
                    "create_parents": boolean("Create the destination folder if missing"),
                    "require_confirmation": boolean("Show the exact move plan even for a small group of notes"),
                    "update_links": boolean("Rewrite links to the moved notes"),
                }),
                &["to_folder"],
            ),
            path_params: &["path", "paths"],
            new_path_params: &["to_folder"],
            intents: &[Organize],
        },
        ToolSpec {
            name: "rename",
            class: Write,
            summary: "Rename a note or folder (same folder).",
            description: "Renames a note or folder in place (`new_name` is a name, not a path; \".md\" is kept for notes). Fails if the name is taken. Folders need the user's confirmation. `update_links: true` rewrites links to it.",
            params: obj(
                json!({
                    "path": s("Note or folder to rename"),
                    "new_name": s("New name (no slashes)"),
                    "update_links": boolean("Rewrite links to the renamed notes"),
                }),
                &["path", "new_name"],
            ),
            path_params: &["path"],
            new_path_params: &["new_name"],
            intents: &[Organize],
        },
        ToolSpec {
            name: "delete",
            class: Destructive,
            summary: "Move notes/folders to the Trash (the user confirms).",
            description: "Moves notes or folders to the macOS Trash. Always asks the user to confirm first and lists the exact paths; never use it to clear or rewrite text (use edit).",
            params: obj(json!({"paths": strings("Notes/folders to delete"), "path": s("One note/folder to delete")}), &[]),
            path_params: &["path", "paths"],
            new_path_params: &[],
            intents: &[Delete],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_the_final_set() {
        let names: Vec<&str> = catalog().iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            [
                "get_context", "list", "tree", "read", "search", "find_by_date", "links", "tags", "notes_with_tag", "frontmatter",
                "git_log", "git_diff", "git_show", "create_note", "edit", "append", "set_frontmatter", "add_tag", "remove_tag",
                "create_folder", "move", "rename", "delete"
            ]
        );
    }

    #[test]
    fn path_params_exist_in_schemas() {
        for s in catalog() {
            for p in s.path_params.iter().chain(s.new_path_params) {
                assert!(s.params["properties"].get(*p).is_some(), "{}.{p}", s.name);
            }
            for r in s.params["required"].as_array().unwrap() {
                assert!(s.params["properties"].get(r.as_str().unwrap()).is_some(), "{}", s.name);
            }
            assert!(s.summary.len() <= 100, "{} summary too long for small models", s.name);
        }
    }
}
