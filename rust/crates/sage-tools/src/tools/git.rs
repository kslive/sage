//! git_log, git_diff, git_show (read-only, via `GitService`).

use sage_vault::GitError;
use serde_json::json;

use super::{A, Done, R, Res};
use crate::ctx::ToolCtx;
use crate::resolve::{Want, resolve, resolve_note};
use crate::types::ToolError;
use crate::workspace::fmt_minute;

/// Lines of a diff/show result before it is cut (explicitly marked).
const MAX_LINES: usize = 400;

fn git_err(e: GitError) -> ToolError {
    match e {
        GitError::NotARepository => ToolError::Io("this vault is not a git repository (no history)".into()),
        GitError::InvalidRev(r) => ToolError::invalid(format!("unknown revision `{r}`"), "a commit hash from git_log"),
        other => ToolError::Io(other.to_string()),
    }
}

fn capped(s: &str) -> (String, bool, usize) {
    let total = s.lines().count();
    if total <= MAX_LINES {
        return (s.trim_end().to_string(), false, total);
    }
    let kept: Vec<&str> = s.lines().take(MAX_LINES).collect();
    (kept.join("\n"), true, total)
}

pub fn log(ctx: &ToolCtx, a: &A) -> R {
    let path = a.str("path").map(|p| resolve(ctx, p, Want::Any)).transpose()?.filter(|p| !p.is_root());
    let limit = a.uint("limit").unwrap_or(20).clamp(1, 100);
    let commits = ctx.vault.git().log(path.as_ref(), limit).map_err(git_err)?;
    let off = *ctx.now.offset();
    let what = path.as_ref().map(|p| format!(" of {p}")).unwrap_or_default();
    let mut text = format!("Git history{what}: {} commits (newest first)", commits.len());
    for c in &commits {
        text.push_str(&format!("\n{} · {} · {} · {}", c.short_hash, fmt_minute(c.date, off), c.author, c.subject));
    }
    let data = json!({
        "path": path,
        "commits": commits.iter().map(|c| json!({"hash": c.hash, "short_hash": c.short_hash, "date": fmt_minute(c.date, off), "author": c.author, "subject": c.subject})).collect::<Vec<_>>(),
    });
    Ok(Res::Done(Done::new(text, data)))
}

pub fn diff(ctx: &ToolCtx, a: &A) -> R {
    let note = resolve_note(ctx, a.str("path").unwrap_or_default())?;
    let rev = a.str("rev");
    let d = ctx.vault.git().diff(&note, rev).map_err(git_err)?;
    let (body, cut, total) = capped(&d);
    let since = rev.map(|r| format!(" since {r}")).unwrap_or_else(|| " (uncommitted)".into());
    let mut text = if d.trim().is_empty() { format!("No changes in {note}{since}.") } else { format!("Diff of {note}{since}:\n{body}") };
    if cut {
        text.push_str(&format!("\n[diff cut at {MAX_LINES} of {total} lines]"));
    }
    let mut out = Done::new(text, json!({"path": note, "rev": rev, "diff": body, "truncated": cut, "total_lines": total}));
    out.truncated = cut;
    Ok(Res::Done(out))
}

pub fn show(ctx: &ToolCtx, a: &A) -> R {
    let rev = a.str("rev").unwrap_or_default();
    // The note may no longer exist under this path: accept the literal path too.
    let note = match resolve_note(ctx, a.str("path").unwrap_or_default()) {
        Ok(p) => p,
        Err(e @ ToolError::Ambiguous { .. }) => return Err(e),
        Err(e) => {
            let raw = a.str("path").unwrap_or_default().trim_start_matches('/');
            let raw = if raw.to_lowercase().ends_with(".md") { raw.to_string() } else { format!("{raw}.md") };
            sage_vault::RelPath::new(&raw).map_err(|_| e)?
        }
    };
    let content = ctx.vault.git().show(&note, rev).map_err(git_err)?;
    let (body, cut, total) = capped(&content);
    let mut text = format!("{note} at {rev} ({total} lines):\n{body}");
    if cut {
        text.push_str(&format!("\n[cut at {MAX_LINES} of {total} lines]"));
    }
    let mut out = Done::new(text, json!({"path": note, "rev": rev, "content": body, "truncated": cut, "total_lines": total}));
    out.truncated = cut;
    Ok(Res::Done(out))
}
