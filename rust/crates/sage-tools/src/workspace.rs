//! The `<workspace>` block (spec 02 R4/R5): where the user is, regenerated every turn. Never the full
//! tree: the cwd listing with counts, ancestors, top-level folders, explicit "… N more" markers,
//! capped by a token budget (small local ≈ 1.5k, cloud ≈ 6k).

use std::time::SystemTime;

use chrono::{DateTime, FixedOffset, Utc};
use sage_core::localization::AppLanguage;
use sage_vault::{Node, NodeId, NodeKind, TreeSnapshot};

use crate::ctx::ToolCtx;
use crate::types::{Scope, SortOrder};

/// Budget for small local models.
pub const SMALL_BUDGET: usize = 1_500;
/// Budget for cloud models.
pub const CLOUD_BUDGET: usize = 6_000;

/// Conservative token estimate: ~4 ASCII chars or ~2 non-ASCII chars (Cyrillic) per token.
pub fn estimate_tokens(s: &str) -> usize {
    let (mut ascii, mut other) = (0usize, 0usize);
    for c in s.chars() {
        if c.is_ascii() {
            ascii += 1
        } else {
            other += 1
        }
    }
    ascii.div_ceil(4) + other.div_ceil(2)
}

pub(crate) fn local_time(t: SystemTime, off: FixedOffset) -> DateTime<FixedOffset> {
    DateTime::<Utc>::from(t).with_timezone(&off)
}

pub(crate) fn fmt_day(t: SystemTime, off: FixedOffset) -> String {
    local_time(t, off).format("%Y-%m-%d").to_string()
}

pub(crate) fn fmt_minute(t: SystemTime, off: FixedOffset) -> String {
    local_time(t, off).format("%Y-%m-%d %H:%M").to_string()
}

pub(crate) fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / 1024.0 / 1024.0)
    }
}

/// `Work/W/Meetings/ (12 notes, 3 folders; 178 notes inside)` — folder line with counts.
pub(crate) fn folder_line(n: &Node) -> String {
    let mut s = format!("📁 {}/ ({} notes", n.path, n.direct_notes);
    if n.direct_folders > 0 {
        s.push_str(&format!(", {} folders", n.direct_folders));
    }
    if n.recursive_notes != n.direct_notes {
        s.push_str(&format!("; {} notes inside", n.recursive_notes));
    }
    s.push(')');
    s
}

/// Children of `id` sorted per the sidebar order (folders first; name, or newest first). For
/// "modified", a folder's date is its newest note below (not the directory's own mtime, which
/// copies/checkouts reset), a note's is its mtime.
pub(crate) fn sorted_children(snap: &TreeSnapshot, id: NodeId, sort: SortOrder) -> Vec<&Node> {
    let mut v: Vec<&Node> = snap.children(id).iter().map(|c| snap.node(*c)).collect();
    if sort == SortOrder::Modified {
        let mut keyed: Vec<(SystemTime, &Node)> = v
            .into_iter()
            .map(|n| {
                let t = match n.kind {
                    NodeKind::Note => n.modified,
                    NodeKind::Folder => snap
                        .find(&n.path)
                        .and_then(|fid| snap.notes_under(fid).map(|x| x.modified).max())
                        .unwrap_or(n.newest_descendant),
                };
                (t, n)
            })
            .collect();
        keyed.sort_by(|a, b| (a.1.kind == NodeKind::Note).cmp(&(b.1.kind == NodeKind::Note)).then_with(|| b.0.cmp(&a.0)));
        v = keyed.into_iter().map(|(_, n)| n).collect();
    }
    v
}

fn weekday(d: &DateTime<FixedOffset>, lang: AppLanguage) -> &'static str {
    use chrono::Datelike;
    let i = d.weekday().num_days_from_monday() as usize;
    match lang {
        AppLanguage::Ru => ["понедельник", "вторник", "среда", "четверг", "пятница", "суббота", "воскресенье"][i],
        _ => ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"][i],
    }
}

/// The workspace block within `budget_tokens` (estimated). Always contains the header (vault, cwd,
/// scope, current note, date, language); listings are cut with "… N more" markers.
pub fn workspace_block(ctx: &ToolCtx, budget_tokens: usize) -> String {
    let snap = ctx.vault.snapshot();
    let off = *ctx.now.offset();
    let root = snap.node(snap.root);
    let vault_name = ctx.vault.root().file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| root.name.clone());
    let cwd_id = snap.find(&ctx.cwd).filter(|id| snap.node(*id).kind == NodeKind::Folder).unwrap_or(snap.root);
    let cwd = snap.node(cwd_id);
    let mut head = vec!["<workspace>".to_string()];
    head.push(format!(
        "vault: {vault_name} ({} notes, {} folders). Paths are relative to the vault root; \"/\" = root.",
        root.recursive_notes, root.recursive_folders
    ));
    let cwd_s = if cwd.path.is_root() { "/".to_string() } else { cwd.path.to_string() };
    head.push(format!("cwd (current folder; tools without a path act here): {cwd_s}"));
    if !cwd.path.is_root() {
        let mut chain = vec!["/".to_string()];
        let mut p = cwd.path.parent();
        let mut anc = Vec::new();
        while let Some(x) = p {
            if x.is_root() {
                break;
            }
            anc.push(x.to_string());
            p = x.parent();
        }
        anc.reverse();
        chain.extend(anc);
        chain.push(cwd_s.clone());
        head.push(format!("path to cwd: {}", chain.join(" › ")));
    }
    head.push(match &ctx.scope {
        Scope::Vault => "chat scope: whole vault".to_string(),
        Scope::Folder(p) => format!("chat scope: folder {}", if p.is_root() { "/".to_string() } else { p.to_string() }),
        Scope::Note(p) => format!("chat scope: note {p}"),
    });
    if let Some(note) = &ctx.current_note
        && let Some(id) = snap.find(note) {
            let n = snap.node(id);
            let mut s = format!(
                "current note: {} — \"{}\", {}, modified {}",
                n.path,
                n.display_name(),
                human_size(n.size),
                fmt_minute(n.modified, off)
            );
            if let Ok(t) = ctx.vault.read(note) {
                s.push_str(&format!(", {} lines", t.text.lines().count()));
                if let Some(fm) = sage_vault::search::frontmatter::parse(&t.text) {
                    let parts: Vec<String> = fm
                        .entries
                        .iter()
                        .take(8)
                        .map(|e| {
                            let v = e.value.to_json();
                            let v = match v {
                                serde_json::Value::String(s) => s,
                                other => other.to_string(),
                            };
                            let v: String = if v.chars().count() > 60 { format!("{}…", v.chars().take(60).collect::<String>()) } else { v };
                            format!("{}: {v}", e.key)
                        })
                        .collect();
                    if !parts.is_empty() {
                        s.push_str(&format!("; frontmatter: {}", parts.join("; ")));
                    }
                }
            }
            head.push(s);
        }
    if let Some(sel) = &ctx.selection {
        let text: String = sel.text.chars().take(300).collect();
        let more = if sel.text.chars().count() > 300 { "…" } else { "" };
        let lines = sel.lines.map(|(a, b)| format!("lines {a}–{b} of ")).unwrap_or_default();
        head.push(format!("selection ({lines}{}): \"{text}{more}\"", sel.note));
    }
    head.push(format!("now: {} {} (UTC{})", ctx.now.format("%Y-%m-%d %H:%M"), weekday(&ctx.now, ctx.language), off));
    head.push(format!("language: {}", if matches!(ctx.language, AppLanguage::Ru) { "ru (answer in Russian)" } else { "en" }));
    if !ctx.permissions.writes_allowed() {
        head.push(
            "note changes by AI: OFF (the user turned them off in Settings). You can only read; if asked to create, edit, \
move or delete, say that changes are off and can be turned on in Settings."
                .to_string(),
        );
    }

    let tail = "</workspace>".to_string();
    let mut used: usize = head.iter().map(|l| estimate_tokens(l) + 1).sum::<usize>() + estimate_tokens(&tail);
    let mut body: Vec<String> = Vec::new();

    // cwd listing.
    let children = sorted_children(&snap, cwd_id, ctx.sidebar_sort);
    let section = format!(
        "cwd contents ({} notes, {} folders here; {} notes inside):",
        cwd.direct_notes, cwd.direct_folders, cwd.recursive_notes
    );
    used += estimate_tokens(&section) + 1;
    body.push(section);
    const MARKER_RESERVE: usize = 16;
    let top_reserve = if cwd.path.is_root() { 0 } else { 60 };
    let mut shown = 0;
    for n in &children {
        let line = match n.kind {
            NodeKind::Folder => format!("  {}", folder_line(n)),
            NodeKind::Note => format!("  📄 {}", n.path),
        };
        let cost = estimate_tokens(&line) + 1;
        if used + cost + MARKER_RESERVE + top_reserve > budget_tokens {
            break;
        }
        used += cost;
        body.push(line);
        shown += 1;
    }
    if children.is_empty() {
        body.push("  (empty)".into());
    } else if shown < children.len() {
        let m = format!("  … {} more (use list path=\"{cwd_s}\" offset={shown})", children.len() - shown);
        used += estimate_tokens(&m) + 1;
        body.push(m);
    }

    // Top-level folders (when the cwd is not the root).
    if !cwd.path.is_root() {
        let tops: Vec<&Node> = sorted_children(&snap, snap.root, ctx.sidebar_sort).into_iter().filter(|n| n.kind == NodeKind::Folder).collect();
        let root_notes = root.direct_notes;
        let section = format!("top-level folders ({} folders, {} notes at the root):", tops.len(), root_notes);
        let sc = estimate_tokens(&section) + 1;
        if used + sc + MARKER_RESERVE <= budget_tokens {
            used += sc;
            body.push(section);
            let mut shown = 0;
            for n in &tops {
                let line = format!("  📁 {}/ ({} notes inside)", n.path, n.recursive_notes);
                let cost = estimate_tokens(&line) + 1;
                if used + cost + MARKER_RESERVE > budget_tokens {
                    break;
                }
                used += cost;
                body.push(line);
                shown += 1;
            }
            if shown < tops.len() {
                body.push(format!("  … {} more (use list path=\"/\")", tops.len() - shown));
            }
        } else {
            body.push(format!("… top-level folders omitted ({}; use list path=\"/\")", tops.len()));
        }
    }
    let mut out = head;
    out.extend(body);
    out.push(tail);
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_estimate() {
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("заметка"), 4);
        assert_eq!(estimate_tokens(""), 0);
    }
}
