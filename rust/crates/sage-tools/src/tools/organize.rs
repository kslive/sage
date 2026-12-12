//! move, rename, delete (+ optional link rewriting).

use std::collections::HashMap;

use sage_vault::search::links::{LinkKind, parse_links};
use sage_vault::{NodeKind, RelPath};
use serde_json::json;

use super::write::Step;
use super::{A, Confirm, Done, R, Res, Writer, vault_err};
use crate::ctx::ToolCtx;
use crate::resolve::{Want, check_writable_folder, check_writable_note, resolve, resolve_folder, resolve_new};
use crate::specs::BULK_LIMIT;
use crate::types::{ChangeOp, ConfirmReason, ToolError};

fn is_folder(ctx: &ToolCtx, p: &RelPath) -> bool {
    let snap = ctx.vault.snapshot();
    snap.find(p).is_some_and(|id| snap.node(id).kind == NodeKind::Folder)
}

fn notes_inside(ctx: &ToolCtx, p: &RelPath) -> u32 {
    let snap = ctx.vault.snapshot();
    snap.find(p).map(|id| snap.node(id).recursive_notes).unwrap_or(0)
}

fn exists(ctx: &ToolCtx, p: &RelPath) -> bool {
    ctx.vault.abs(p).map(|a| a.exists()).unwrap_or(false)
}

/// Resolves existing sources; rejects the root, hidden and `assets` paths.
fn sources(ctx: &ToolCtx, raws: &[String]) -> Result<Vec<(RelPath, bool)>, ToolError> {
    let mut out: Vec<(RelPath, bool)> = Vec::new();
    for r in raws {
        let p = resolve(ctx, r, Want::Any)?;
        if p.is_root() {
            return Err(ToolError::ReadOnlyPath);
        }
        let folder = is_folder(ctx, &p);
        if folder {
            check_writable_folder(&p)?;
        } else {
            check_writable_note(ctx, &p)?;
        }
        if !out.iter().any(|(q, _)| *q == p) {
            out.push((p, folder));
        }
    }
    // An item inside another listed folder goes with that folder.
    let folders: Vec<RelPath> = out.iter().filter(|(_, f)| *f).map(|(p, _)| p.clone()).collect();
    out.retain(|(p, _)| !folders.iter().any(|f| f != p && p.starts_with(f)));
    Ok(out)
}

fn etags(ctx: &ToolCtx, items: &[(RelPath, bool)]) -> Vec<(RelPath, Option<sage_vault::Etag>)> {
    // The confirmation card also covers every note inside a moved/deleted folder.
    let snap = ctx.vault.snapshot();
    let mut tags = Vec::new();
    for (p, folder) in items {
        if !folder {
            tags.push((p.clone(), ctx.vault.etag(p).ok()));
        } else if let Some(id) = snap.find(p) {
            for n in snap.notes_under(id) {
                tags.push((n.path.clone(), ctx.vault.etag(&n.path).ok()));
            }
        }
    }
    tags
}

/// old note path → new note path for every note moved by moving `from` (a note or folder) to `to`.
fn note_mapping(ctx: &ToolCtx, from: &RelPath, to: &RelPath, folder: bool) -> Vec<(RelPath, RelPath)> {
    if !folder {
        return vec![(from.clone(), to.clone())];
    }
    let snap = ctx.vault.snapshot();
    let Some(id) = snap.find(from) else { return Vec::new() };
    snap.notes_under(id).filter_map(|n| n.path.strip_prefix(from).map(|rest| (n.path.clone(), to.join_rel(&rest)))).collect()
}

/// `to` written relative to the folder `from_dir` (`../x/y.md`).
fn relative(from_dir: &RelPath, to: &RelPath) -> String {
    let a: Vec<&str> = from_dir.segments().filter(|s| !s.is_empty()).collect();
    let b: Vec<&str> = to.segments().collect();
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut parts: Vec<String> = std::iter::repeat_n("..".to_string(), a.len() - common).collect();
    parts.extend(b[common..].iter().map(|s| s.to_string()));
    parts.join("/")
}

fn encode_spaces(s: &str) -> String {
    s.replace(' ', "%20")
}

/// Link rewrites needed after moving notes per `mapping` (old → new): (old path of the note to
/// edit, its path after the move, its text now, the rewritten text).
fn plan_link_rewrites(ctx: &ToolCtx, mapping: &[(RelPath, RelPath)]) -> Vec<(RelPath, RelPath, sage_vault::NoteText, String)> {
    let moved: HashMap<&RelPath, &RelPath> = mapping.iter().map(|(a, b)| (a, b)).collect();
    let mut candidates: Vec<RelPath> = mapping.iter().map(|(a, _)| a.clone()).collect();
    for (old, _) in mapping {
        candidates.extend(ctx.index.links(old).incoming.into_iter().map(|l| l.from));
    }
    candidates.sort();
    candidates.dedup();
    let mut out = Vec::new();
    for c_old in candidates {
        let Ok(t) = ctx.vault.read(&c_old) else { continue };
        let c_new = moved.get(&c_old).map(|p| (*p).clone()).unwrap_or_else(|| c_old.clone());
        let c_dir = c_new.parent().unwrap_or_else(RelPath::root);
        let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
        for l in parse_links(&t.text) {
            let Some(target_old) = ctx.index.resolve_link(&c_old, l.kind, &l.target) else { continue };
            let target_new = moved.get(&target_old).map(|p| (*p).clone()).unwrap_or_else(|| target_old.clone());
            if target_new == target_old && c_new == c_old {
                continue;
            }
            let raw = &t.text[l.target_span.clone()];
            let replacement = match l.kind {
                LinkKind::Markdown => {
                    let keep_md = l.target.to_lowercase().ends_with(".md");
                    let mut p = if raw.starts_with('/') { format!("/{target_new}") } else { relative(&c_dir, &target_new) };
                    if !keep_md {
                        p = p.strip_suffix(".md").map(str::to_string).unwrap_or(p);
                    }
                    let angle = t.text[..l.target_span.start].ends_with('<');
                    if !angle && (raw.contains("%20") || p.contains(' ')) {
                        p = encode_spaces(&p);
                    }
                    p
                }
                LinkKind::Wiki => {
                    if target_new.stem() == target_old.stem() && !l.target.contains('/') {
                        continue;
                    }
                    if l.target.contains('/') {
                        target_new.as_str().strip_suffix(".md").unwrap_or(target_new.as_str()).to_string()
                    } else {
                        target_new.stem().to_string()
                    }
                }
            };
            if replacement != raw {
                edits.push((l.target_span.clone(), replacement));
            }
        }
        if edits.is_empty() {
            continue;
        }
        let mut text = t.text.clone();
        for (r, s) in edits.into_iter().rev() {
            text.replace_range(r, &s);
        }
        out.push((c_old, c_new, t, text));
    }
    out
}

fn rewrite_steps(plan: Vec<(RelPath, RelPath, sage_vault::NoteText, String)>) -> (Vec<Step>, Vec<RelPath>) {
    let mut steps = Vec::new();
    let mut paths = Vec::new();
    for (_, new_path, before, after) in plan {
        paths.push(new_path.clone());
        steps.push(Step::Write { path: new_path, before: Some(before), after });
    }
    (steps, paths)
}

pub fn move_items(ctx: &ToolCtx, a: &A, call_id: &str, confirmed: bool) -> R {
    let w = Writer::new(ctx, call_id)?;
    let items = sources(ctx, &a.strs("paths"))?;
    let raw_dest = a.str("to_folder").unwrap_or_default();
    let mut steps: Vec<Step> = Vec::new();
    let dest = match resolve_folder(ctx, raw_dest) {
        Ok(d) => d,
        Err(ToolError::NotFound { path, suggestions }) => {
            if !a.flag("create_parents") {
                return Err(ToolError::NotFound { path, suggestions });
            }
            let np = resolve_new(ctx, raw_dest, false, true)?;
            steps.extend(np.missing.iter().cloned().map(Step::Mkdir));
            steps.push(Step::Mkdir(np.path.clone()));
            np.path
        }
        Err(e) => return Err(e),
    };
    if !dest.is_root() {
        check_writable_folder(&dest)?;
    }
    let mut moves: Vec<(RelPath, RelPath, bool)> = Vec::new();
    for (src, folder) in &items {
        let to = dest.join(src.name()).map_err(vault_err)?;
        if to == *src {
            continue;
        }
        if *folder && dest.starts_with(src) {
            return Err(ToolError::invalid(format!("cannot move `{src}` into itself"), "a destination outside the folder"));
        }
        if exists(ctx, &to) {
            return Err(ToolError::Exists(to));
        }
        moves.push((src.clone(), to, *folder));
    }
    if moves.is_empty() {
        return Ok(Res::Done(Done::new(format!("Nothing to move: already in {dest}."), json!({"moved": [], "to_folder": dest}))));
    }
    let any_folder = moves.iter().any(|m| m.2);
    if !confirmed && (any_folder || moves.len() > BULK_LIMIT || a.flag("require_confirmation")) {
        let n: u32 = moves.iter().filter(|m| m.2).map(|m| notes_inside(ctx, &m.0)).sum();
        let dest_s = if dest.is_root() { "/".to_string() } else { dest.to_string() };
        return Ok(Res::Confirm(Confirm {
            reason: if any_folder { ConfirmReason::FolderMove } else { ConfirmReason::Bulk },
            paths: moves.iter().map(|m| m.0.clone()).collect(),
            to: Some(dest.clone()),
            notes_inside: n,
            etags: etags(ctx, &items),
            summary: format!("Move {} item(s) to {dest_s}", moves.len()),
        }));
    }
    let mut rewritten = Vec::new();
    let link_steps = if a.flag("update_links") {
        let mapping: Vec<(RelPath, RelPath)> = moves.iter().flat_map(|(f, t, folder)| note_mapping(ctx, f, t, *folder)).collect();
        let (s, p) = rewrite_steps(plan_link_rewrites(ctx, &mapping));
        rewritten = p;
        s
    } else {
        Vec::new()
    };
    for (from, to, folder) in &moves {
        steps.push(Step::Move { from: from.clone(), to: to.clone(), folder: *folder });
    }
    steps.extend(link_steps);
    let (first_from, first_to) = (moves[0].0.clone(), moves[0].1.clone());
    let (rec, _) = w.apply(ChangeOp::Move, first_to, Some(first_from), steps)?;
    let mut text = format!("Moved to {}:", if dest.is_root() { "/".to_string() } else { dest.to_string() });
    for (f, t, _) in &moves {
        text.push_str(&format!("\n{f} → {t}"));
    }
    if !rewritten.is_empty() {
        text.push_str(&format!("\nUpdated links in {} note(s).", rewritten.len()));
    }
    text.push_str("\nThe user can undo this.");
    let data = json!({
        "to_folder": dest, "change_id": rec.id,
        "moved": moves.iter().map(|(f, t, folder)| json!({"from": f, "path": t, "kind": if *folder { "folder" } else { "note" }})).collect::<Vec<_>>(),
        "links_updated": rewritten,
    });
    let mut d = Done::new(text, data);
    d.change = Some(rec);
    Ok(Res::Done(d))
}

pub fn rename(ctx: &ToolCtx, a: &A, call_id: &str, confirmed: bool) -> R {
    let w = Writer::new(ctx, call_id)?;
    let items = sources(ctx, &[a.str("path").unwrap_or_default().to_string()])?;
    let (src, folder) = items.into_iter().next().ok_or(ToolError::ReadOnlyPath)?;
    let mut name = a.str("new_name").unwrap_or_default().trim().to_string();
    if name.contains('/') || name.contains('\\') {
        return Err(ToolError::invalid("`new_name` is a name, not a path (use move to change the folder)", "rename(path, new_name)"));
    }
    if !folder && !name.to_lowercase().ends_with(".md") {
        name.push_str(".md");
    }
    let parent = src.parent().unwrap_or_else(RelPath::root);
    let to = parent.join(&name).map_err(vault_err)?;
    if folder {
        check_writable_folder(&to)?;
    } else {
        check_writable_note(ctx, &to)?;
    }
    if to == src {
        return Ok(Res::Done(Done::new(format!("Nothing to rename: {src} already has this name."), json!({"path": src, "changed": false}))));
    }
    let case_only = to.as_str().to_lowercase() == src.as_str().to_lowercase();
    if exists(ctx, &to) && !case_only {
        return Err(ToolError::Exists(to));
    }
    if folder && !confirmed {
        return Ok(Res::Confirm(Confirm {
            reason: ConfirmReason::FolderRename,
            paths: vec![src.clone()],
            to: Some(to.clone()),
            notes_inside: notes_inside(ctx, &src),
            etags: etags(ctx, &[(src.clone(), true)]),
            summary: format!("Rename folder {src} to {}", to.name()),
        }));
    }
    let mut steps = vec![Step::Move { from: src.clone(), to: to.clone(), folder }];
    let mut rewritten = Vec::new();
    if a.flag("update_links") {
        let (s, p) = rewrite_steps(plan_link_rewrites(ctx, &note_mapping(ctx, &src, &to, folder)));
        steps.extend(s);
        rewritten = p;
    }
    let (rec, _) = w.apply(ChangeOp::Rename, to.clone(), Some(src.clone()), steps)?;
    let mut text = format!("Renamed {src} → {to}.");
    if !rewritten.is_empty() {
        text.push_str(&format!(" Updated links in {} note(s).", rewritten.len()));
    }
    text.push_str(" The user can undo this.");
    let data = json!({"from": src, "path": to, "kind": if folder { "folder" } else { "note" }, "change_id": rec.id, "links_updated": rewritten});
    let mut d = Done::new(text, data);
    d.change = Some(rec);
    Ok(Res::Done(d))
}

pub fn delete(ctx: &ToolCtx, a: &A, call_id: &str, confirmed: bool) -> R {
    let w = Writer::new(ctx, call_id)?;
    let items = sources(ctx, &a.strs("paths"))?;
    if items.is_empty() {
        return Err(ToolError::invalid("nothing to delete", "delete(paths: [..])"));
    }
    let inside: u32 = items.iter().filter(|i| i.1).map(|i| notes_inside(ctx, &i.0)).sum();
    if !confirmed {
        let mut summary = format!("Move {} item(s) to the Trash", items.len());
        if inside > 0 {
            summary.push_str(&format!(" ({inside} notes inside folders)"));
        }
        return Ok(Res::Confirm(Confirm {
            reason: if items.len() > BULK_LIMIT { ConfirmReason::Bulk } else { ConfirmReason::Delete },
            paths: items.iter().map(|i| i.0.clone()).collect(),
            to: None,
            notes_inside: inside,
            etags: etags(ctx, &items),
            summary,
        }));
    }
    let steps: Vec<Step> = items.iter().map(|(p, f)| Step::Trash { path: p.clone(), folder: *f }).collect();
    let (rec, _) = w.apply(ChangeOp::Delete, items[0].0.clone(), None, steps)?;
    let mut text = "Moved to the Trash:".to_string();
    for (p, f) in &items {
        text.push_str(&format!("\n{p}{}", if *f { "/" } else { "" }));
    }
    text.push_str("\nThe user can undo this.");
    let data = json!({
        "deleted": items.iter().map(|(p, f)| json!({"path": p, "kind": if *f { "folder" } else { "note" }})).collect::<Vec<_>>(),
        "notes_inside": inside, "change_id": rec.id,
    });
    let mut d = Done::new(text, data);
    d.change = Some(rec);
    Ok(Res::Done(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_links() {
        let r = |a: &str, b: &str| relative(&RelPath::new(a).unwrap(), &RelPath::new(b).unwrap());
        assert_eq!(r("Work/W", "Work/W/Meetings/a.md"), "Meetings/a.md");
        assert_eq!(r("Work/U", "Work/W/a.md"), "../W/a.md");
        assert_eq!(r("", "x.md"), "x.md");
        assert_eq!(r("A/B", "x.md"), "../../x.md");
    }
}
