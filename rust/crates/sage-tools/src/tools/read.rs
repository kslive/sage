//! get_context, list, tree, read, frontmatter.

use sage_vault::search::frontmatter as fmt_fm;
use sage_vault::{Node, NodeId, NodeKind, TreeSnapshot};
use serde_json::{Value, json};

use super::{A, Done, R, Res, vault_err};
use crate::ctx::ToolCtx;
use crate::resolve::{resolve_folder, resolve_note};
use crate::specs::{LIST_LIMIT, LIST_MAX, READ_LINES, READ_MAX_CHARS, READ_MAX_LINES, TREE_DEPTH, TREE_LINES, TREE_MAX_DEPTH, TREE_MAX_LINES};
use crate::types::{Scope, SortOrder, ToolError};
use crate::workspace::{CLOUD_BUDGET, folder_line, fmt_day, human_size, sorted_children, workspace_block};

fn shown(p: &sage_vault::RelPath) -> String {
    if p.is_root() { "/".into() } else { p.to_string() }
}

pub fn get_context(ctx: &ToolCtx) -> R {
    let text = workspace_block(ctx, CLOUD_BUDGET);
    let scope = match &ctx.scope {
        Scope::Vault => json!({"kind": "vault"}),
        Scope::Folder(p) => json!({"kind": "folder", "path": shown(p)}),
        Scope::Note(p) => json!({"kind": "note", "path": p}),
    };
    let data = json!({
        "vault": ctx.vault.root().file_name().map(|n| n.to_string_lossy().to_string()),
        "cwd": shown(&ctx.cwd),
        "current_note": ctx.current_note,
        "scope": scope,
        "now": ctx.now.to_rfc3339(),
    });
    Ok(Res::Done(Done::new(text, data)))
}

fn entry_json(n: &Node, level: usize, off: chrono::FixedOffset) -> Value {
    match n.kind {
        NodeKind::Folder => json!({
            "path": n.path, "kind": "folder", "title": n.display_name(), "level": level,
            "direct_notes": n.direct_notes, "direct_folders": n.direct_folders,
            "children_count": n.direct_notes + n.direct_folders, "note_count": n.recursive_notes,
            "modified": fmt_day(n.newest_descendant, off),
        }),
        NodeKind::Note => json!({
            "path": n.path, "kind": "note", "title": n.display_name(), "level": level,
            "size": n.size, "modified": fmt_day(n.modified, off),
        }),
    }
}

fn walk<'s>(snap: &'s TreeSnapshot, id: NodeId, level: usize, depth: usize, sort: SortOrder, out: &mut Vec<(usize, &'s Node)>) {
    for n in sorted_children(snap, id, sort) {
        out.push((level, n));
        if n.kind == NodeKind::Folder && level + 1 < depth
            && let Some(cid) = snap.find(&n.path) {
                walk(snap, cid, level + 1, depth, sort, out);
            }
    }
}

pub fn list(ctx: &ToolCtx, a: &A) -> R {
    let folder = resolve_folder(ctx, a.str("path").unwrap_or("."))?;
    let snap = ctx.vault.snapshot();
    let id = snap.find(&folder).ok_or_else(|| ToolError::NotFound { path: folder.to_string(), suggestions: Vec::new() })?;
    let node = snap.node(id);
    let depth = if a.flag("recursive") { usize::MAX } else { a.uint("depth").unwrap_or(1).max(1) };
    let sort = match a.str("sort") {
        Some("modified") => SortOrder::Modified,
        Some("name") => SortOrder::Name,
        _ => ctx.sidebar_sort,
    };
    let kind = a.str("kind").unwrap_or("all");
    let mut all = Vec::new();
    walk(&snap, id, 0, depth, sort, &mut all);
    all.retain(|(_, n)| match kind {
        "folders" => n.kind == NodeKind::Folder,
        "notes" => n.kind == NodeKind::Note,
        _ => true,
    });
    let total = all.len();
    let offset = a.uint("offset").unwrap_or(0).min(total);
    let limit = a.uint("limit").unwrap_or(LIST_LIMIT).clamp(1, LIST_MAX);
    let page = &all[offset..(offset + limit).min(total)];
    let off = *ctx.now.offset();
    let mut text = format!(
        "Folder {}: {} notes and {} folders directly inside; {} notes in total (all levels).",
        shown(&folder),
        node.direct_notes,
        node.direct_folders,
        node.recursive_notes
    );
    if total == 0 {
        text.push_str("\n(empty)");
    }
    for (level, n) in page {
        let indent = "  ".repeat(*level);
        let line = match n.kind {
            NodeKind::Folder => folder_line(n),
            NodeKind::Note => format!("📄 {} · {} · {}", n.path, human_size(n.size), fmt_day(n.modified, off)),
        };
        text.push('\n');
        text.push_str(&indent);
        text.push_str(&line);
    }
    let end = offset + page.len();
    let has_more = end < total;
    if has_more {
        text.push_str(&format!(
            "\n… {} more — call list(path=\"{}\", offset={end}{})",
            total - end,
            shown(&folder),
            if depth > 1 { if a.flag("recursive") { ", recursive=true".to_string() } else { format!(", depth={depth}") } } else { String::new() }
        ));
    }
    let data = json!({
        "path": shown(&folder), "kind": "folder",
        "direct_notes": node.direct_notes, "direct_folders": node.direct_folders, "recursive_notes": node.recursive_notes,
        "total": total, "offset": offset, "limit": limit, "has_more": has_more,
        "next_offset": if has_more { Some(end) } else { None },
        "entries": page.iter().map(|(l, n)| entry_json(n, *l, off)).collect::<Vec<_>>(),
    });
    let mut d = Done::new(text, data);
    d.truncated = has_more;
    d.next_offset = has_more.then_some(end);
    Ok(Res::Done(d))
}

pub fn tree(ctx: &ToolCtx, a: &A) -> R {
    let folder = resolve_folder(ctx, a.str("path").unwrap_or("."))?;
    let snap = ctx.vault.snapshot();
    let id = snap.find(&folder).ok_or_else(|| ToolError::NotFound { path: folder.to_string(), suggestions: Vec::new() })?;
    let node = snap.node(id);
    let max_depth = a.uint("max_depth").unwrap_or(TREE_DEPTH).clamp(1, TREE_MAX_DEPTH);
    let limit = a.uint("limit").unwrap_or(TREE_LINES).clamp(10, TREE_MAX_LINES);
    struct Acc {
        lines: Vec<String>,
        entries: Vec<Value>,
        cut: usize,
        limit: usize,
        max: usize,
        sort: SortOrder,
    }
    fn rec(snap: &TreeSnapshot, id: NodeId, level: usize, acc: &mut Acc) {
        let kids = sorted_children(snap, id, acc.sort);
        for (i, n) in kids.iter().enumerate() {
            if acc.lines.len() >= acc.limit {
                acc.cut += kids.len() - i;
                acc.lines.push(format!("{}… {} more", "  ".repeat(level + 1), kids.len() - i));
                return;
            }
            let indent = "  ".repeat(level + 1);
            acc.entries.push(json!({"path": n.path, "kind": if n.kind == NodeKind::Folder { "folder" } else { "note" }, "level": level + 1}));
            match n.kind {
                NodeKind::Note => acc.lines.push(format!("{indent}📄 {}", n.name)),
                NodeKind::Folder => {
                    let deeper = level + 1 < acc.max;
                    let counts = if n.direct_folders > 0 {
                        format!("{} notes, {} folders; {} inside", n.direct_notes, n.direct_folders, n.recursive_notes)
                    } else {
                        format!("{} notes", n.direct_notes)
                    };
                    let more = if !deeper && (n.direct_notes + n.direct_folders) > 0 { " …" } else { "" };
                    acc.lines.push(format!("{indent}📁 {}/ ({counts}){more}", n.name));
                    if deeper
                        && let Some(cid) = snap.find(&n.path) {
                            rec(snap, cid, level + 1, acc);
                        }
                }
            }
        }
    }
    let mut acc = Acc {
        lines: vec![format!("{}/ ({} notes inside)", shown(&folder).trim_end_matches('/'), node.recursive_notes)],
        entries: Vec::new(),
        cut: 0,
        limit,
        max: max_depth,
        sort: ctx.sidebar_sort,
    };
    rec(&snap, id, 0, &mut acc);
    let cut = acc.cut;
    let mut text = acc.lines.join("\n");
    text.push_str(&format!(
        "\n(names are relative to {}; \"…\" = deeper levels not shown — use list or tree with that path)",
        shown(&folder)
    ));
    let data = json!({"path": shown(&folder), "notes": node.recursive_notes, "max_depth": max_depth, "lines": acc.lines.len(), "truncated": cut > 0, "entries": acc.entries});
    let mut d = Done::new(text, data);
    d.truncated = cut > 0;
    Ok(Res::Done(d))
}

/// Text following an exact paragraph marker, allowing common Markdown heading/emphasis
/// delimiters. Never treat "A.2" or "A2" as a line labelled "A".
pub fn paragraph_body<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    if prefix.is_empty() { return None; }
    let tail = line.trim_start_matches([' ', '\t', '#', '*', '_', '>']).strip_prefix(prefix)?;
    if let Some(after_dot) = tail.strip_prefix('.')
        && after_dot.starts_with(|c: char| c.is_alphanumeric() || c == '-')
    {
        return None;
    }
    if !tail.is_empty() && !tail.starts_with(|c: char| c.is_whitespace() || ".):*–—".contains(c)) {
        return None;
    }
    Some(tail.trim_start_matches(['.', ':', ')', '*', '–', '—', ' ', '\t']))
}

pub fn read(ctx: &ToolCtx, a: &A) -> R {
    let note = resolve_note(ctx, a.str("path").unwrap_or_default())?;
    let t = ctx.vault.read(&note).map_err(vault_err)?;
    let all: Vec<&str> = t.text.lines().collect();
    let total = all.len();
    let start = if let Some(prefix) = a.str("line_prefix") {
        let prefix = prefix.trim();
        if prefix.is_empty() || a.uint("offset_line").is_some() {
            return Err(ToolError::invalid("use a non-empty line_prefix without offset_line", "line_prefix: string"));
        }
        let mut lines = all.iter().enumerate().filter(|(_, s)| paragraph_body(s, prefix).is_some());
        let Some((i,_)) = lines.next() else {
            return Err(ToolError::AnchorNotFound { old: prefix.to_owned() });
        };
        if lines.next().is_some() {
            return Err(ToolError::AnchorNotUnique { old: prefix.to_owned(), count: 2 + lines.count(), matches: Vec::new() });
        }
        i + 1
    } else {
        a.uint("offset_line").unwrap_or(1).max(1)
    };
    if total > 0 && start > total {
        return Err(ToolError::invalid(format!("offset_line {start} is past the end (the note has {total} lines)"), "offset_line between 1 and total_lines"));
    }
    let limit = a.uint("limit_lines").unwrap_or(READ_LINES).clamp(1, READ_MAX_LINES);
    let width = total.max(1).to_string().len();
    let mut body = String::new();
    let mut content = String::new();
    let mut chars = 0usize;
    let mut last = start.saturating_sub(1);
    for (i, line) in all.iter().enumerate().skip(start - 1).take(limit) {
        let n = line.chars().count();
        if chars + n > READ_MAX_CHARS && i + 1 > start {
            break;
        }
        let line: String = if n > READ_MAX_CHARS { format!("{}…[line cut at {READ_MAX_CHARS} chars]", line.chars().take(READ_MAX_CHARS).collect::<String>()) } else { line.to_string() };
        chars += n.min(READ_MAX_CHARS);
        body.push_str(&format!("{:>width$}| {line}\n", i + 1));
        content.push_str(&line);
        content.push('\n');
        last = i + 1;
    }
    let truncated = last < total;
    let fm = fmt_fm::parse(&t.text).map(|f| f.to_json()).unwrap_or_else(|| json!({}));
    let off = *ctx.now.offset();
    let mut text = format!(
        "📄 {note} · {total} lines · modified {} · etag {}\n(line numbers are not part of the text)\n",
        crate::workspace::fmt_minute(t.modified, off),
        t.etag.as_str()
    );
    if total == 0 {
        text.push_str("(empty note)\n");
    }
    text.push_str(&body);
    if truncated {
        text.push_str(&format!(
            "[showing lines {start}–{last} of {total}; continue with read(path=\"{note}\", offset_line={})]",
            last + 1
        ));
    } else if start > 1 {
        text.push_str(&format!("[lines {start}–{last} of {total}; end of note]"));
    }
    let data = json!({
        "path": note, "title": note.stem(), "total_lines": total, "offset_line": start, "last_line": last,
        "truncated": truncated, "next_offset_line": if truncated { Some(last + 1) } else { None },
        "etag": t.etag, "modified": fmt_day(t.modified, off), "size": t.text.len(), "frontmatter": fm, "content": content,
    });
    let mut d = Done::new(text.trim_end().to_string(), data);
    d.truncated = truncated;
    d.next_offset = truncated.then_some(last + 1);
    Ok(Res::Done(d))
}

pub fn frontmatter(ctx: &ToolCtx, a: &A) -> R {
    let note = resolve_note(ctx, a.str("path").unwrap_or_default())?;
    let t = ctx.vault.read(&note).map_err(vault_err)?;
    let fm = fmt_fm::parse(&t.text).map(|f| f.to_json()).unwrap_or_else(|| json!({}));
    let text = if fm.as_object().is_some_and(|m| m.is_empty()) {
        format!("{note} has no frontmatter.")
    } else {
        format!("Frontmatter of {note}: {fm}")
    };
    Ok(Res::Done(Done::new(text, json!({"path": note, "frontmatter": fm, "etag": t.etag}))))
}
