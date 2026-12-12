//! Path resolution (spec 02 R6) and the sandbox (R8).
//!
//! Order: exact vault-relative path → relative to `cwd` → unique name/suffix match in the `cwd`
//! subtree → unique match in the vault. Each step tries the exact spelling first, then a
//! case-insensitive one (APFS is case-insensitive). Ambiguity is an error listing every
//! candidate; nothing is ever picked silently, and there is no fallback to the root.

use std::path::Path;

use sage_vault::{NodeKind, RelPath, TreeSnapshot};

use crate::ctx::ToolCtx;
use crate::types::ToolError;

/// What a path argument must name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Note,
    Folder,
    Any,
}

/// Max candidates listed in `Ambiguous`.
pub const MAX_CANDIDATES: usize = 20;
const MAX_SUGGESTIONS: usize = 5;

/// A cleaned path argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cleaned {
    /// '/'-separated, no leading/trailing '/', no '.' segments. Empty = "here" (cwd or root).
    pub text: String,
    /// Written as vault-root-relative (`/x`, or an absolute path inside the vault).
    pub rooted: bool,
    /// As the model wrote it (for messages).
    pub raw: String,
}

/// Normalises a model-written path: quotes/backticks, `[title](path.md)` links, `\`, `%20`,
/// absolute paths inside the vault, `./`, a leaked JSON tail (`Helpers/”, `). Rejects `..`, `~`, absolute paths
/// outside the vault.
pub(crate) fn clean(ctx: &ToolCtx, raw: &str) -> Result<Cleaned, ToolError> {
    let mut s = raw.trim().to_string();
    // [Title](path.md) → path.md
    if s.starts_with('[') && s.ends_with(')')
        && let Some(i) = s.find("](") {
            s = s[i + 2..s.len() - 1].to_string();
        }
    for (a, b) in [('"', '"'), ('\'', '\''), ('`', '`'), ('«', '»'), ('<', '>'), ('“', '”')] {
        if s.len() >= 2 && s.starts_with(a) && s.ends_with(b) {
            s = s[a.len_utf8()..s.len() - b.len_utf8()].trim().to_string();
        }
    }
    // A small model closing the string with a typographic quote leaks the JSON tail into the value (`Helpers/”, `).
    if let Some(t) = s.trim_end_matches([',', ' ']).strip_suffix(['”', '“', '"']) {
        s = t.trim_end().to_string();
    }
    s = s.replace('\\', "/");
    if s.contains('%') {
        s = sage_vault::search::links::percent_decode(&s);
    }
    if s.starts_with('~') {
        return Err(ToolError::OutsideVault);
    }
    let mut rooted = false;
    if s.starts_with('/') {
        let root = ctx.vault.root().to_string_lossy().to_string();
        if let Some(rest) = s.strip_prefix(&root).filter(|r| r.is_empty() || r.starts_with('/')) {
            s = rest.to_string();
        } else if s.len() > 1 && Path::new(&s).exists() {
            // A real absolute path somewhere else on disk.
            return Err(ToolError::OutsideVault);
        }
        rooted = true;
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in s.split('/') {
        match seg.trim() {
            "" | "." => {}
            ".." => return Err(ToolError::OutsideVault),
            _ => parts.push(seg),
        }
    }
    Ok(Cleaned { text: parts.join("/"), rooted, raw: raw.trim().to_string() })
}

fn kind_ok(kind: NodeKind, want: Want) -> bool {
    match want {
        Want::Any => true,
        Want::Note => kind == NodeKind::Note,
        Want::Folder => kind == NodeKind::Folder,
    }
}

/// Spellings to try for `s`: notes may omit `.md`.
fn variants(s: &str, want: Want) -> Vec<String> {
    let mut v = vec![s.to_string()];
    if want != Want::Folder && !s.to_lowercase().ends_with(".md") {
        v.push(format!("{s}.md"));
    }
    v
}

fn rel(s: &str) -> Option<RelPath> {
    RelPath::new(s).ok()
}

/// Exact lookup of `s` (vault-relative). `Ok(None)` = absent; `Err(wrong kind)` when only the other
/// kind exists there.
fn exact(snap: &TreeSnapshot, s: &str, want: Want) -> Result<Option<RelPath>, RelPath> {
    let mut wrong = None;
    for v in variants(s, want) {
        let Some(p) = rel(&v) else { continue };
        if let Some(id) = snap.find(&p) {
            let n = snap.node(id);
            if kind_ok(n.kind, want) {
                return Ok(Some(p));
            }
            wrong.get_or_insert(p);
        }
    }
    match wrong {
        Some(w) => Err(w),
        None => Ok(None),
    }
}

/// Case-insensitive exact lookup (unique) of `s`.
fn exact_ci(snap: &TreeSnapshot, s: &str, want: Want) -> Vec<RelPath> {
    let wanted: Vec<String> = variants(s, want).into_iter().filter_map(|v| rel(&v)).map(|p| p.as_str().to_lowercase()).collect();
    snap.nodes()
        .filter(|(_, n)| kind_ok(n.kind, want) && !n.path.is_root())
        .filter(|(_, n)| wanted.iter().any(|w| n.path.as_str().to_lowercase() == *w))
        .map(|(_, n)| n.path.clone())
        .collect()
}

/// Nodes under `base` whose path ends with the segments of `s` (case-insensitive; notes may omit
/// `.md`).
fn suffix_matches(snap: &TreeSnapshot, base: &RelPath, s: &str, want: Want) -> Vec<RelPath> {
    let Some(base_id) = snap.find(base) else { return Vec::new() };
    let tails: Vec<String> = variants(s, want).into_iter().filter_map(|v| rel(&v)).map(|p| p.as_str().to_lowercase()).collect();
    let mut out: Vec<RelPath> = snap
        .subtree(base_id)
        .filter(|n| kind_ok(n.kind, want) && !n.path.is_root() && n.path != *base)
        .filter(|n| {
            let p = n.path.as_str().to_lowercase();
            tails.iter().any(|t| p == *t || p.ends_with(&format!("/{t}")))
        })
        .map(|n| n.path.clone())
        .collect();
    out.sort();
    out.dedup();
    out
}

fn ambiguous(query: &str, mut c: Vec<RelPath>) -> ToolError {
    c.sort();
    c.truncate(MAX_CANDIDATES);
    ToolError::Ambiguous { query: query.to_string(), candidates: c }
}

fn wrong_kind(p: &RelPath, want: Want) -> ToolError {
    match want {
        Want::Folder => ToolError::invalid(format!("`{p}` is a note, not a folder (use read)"), "a folder path".to_string()),
        _ => ToolError::invalid(format!("`{p}` is a folder, not a note (use list)"), "a note path".to_string()),
    }
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Up to 5 similarly named nodes of the wanted kind (cwd subtree first).
pub(crate) fn suggestions(snap: &TreeSnapshot, cwd: &RelPath, s: &str, want: Want) -> Vec<RelPath> {
    let needle = s.rsplit('/').next().unwrap_or(s).to_lowercase();
    let needle = needle.strip_suffix(".md").unwrap_or(&needle).to_string();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(usize, bool, RelPath)> = snap
        .nodes()
        .filter(|(_, n)| kind_ok(n.kind, want) && !n.path.is_root())
        .filter_map(|(_, n)| {
            let name = n.display_name().to_lowercase();
            let d = levenshtein(&name, &needle);
            let close = name.contains(&needle) || needle.contains(&name) && name.chars().count() >= 3;
            let limit = (needle.chars().count() / 3).max(2);
            (close || d <= limit).then(|| (if close { 0 } else { d }, !n.path.starts_with(cwd), n.path.clone()))
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
    scored.into_iter().take(MAX_SUGGESTIONS).map(|x| x.2).collect()
}

/// Resolves an EXISTING path argument (R6).
pub fn resolve(ctx: &ToolCtx, raw: &str, want: Want) -> Result<RelPath, ToolError> {
    let c = clean(ctx, raw)?;
    let snap = ctx.vault.snapshot();
    if c.text.is_empty() {
        return match want {
            Want::Note => Err(ToolError::invalid("a note path is required", "a note path such as \"Folder/Note.md\"")),
            _ if c.rooted || raw.trim() == "/" => Ok(RelPath::root()),
            _ => Ok(ctx.cwd.clone()),
        };
    }
    if rel(&c.text).is_some_and(|p| p.is_hidden()) || c.text.split('/').any(|s| s.starts_with('.')) {
        return Err(ToolError::NotFound { path: c.raw, suggestions: Vec::new() });
    }
    let cwd = if snap.find(&ctx.cwd).is_some() { ctx.cwd.clone() } else { RelPath::root() };
    let mut wrong: Option<RelPath> = None;
    // 1. exact vault-relative; 2. relative to cwd.
    let mut bases = vec![String::new()];
    if !c.rooted && !cwd.is_root() {
        bases.push(cwd.as_str().to_string());
    }
    for base in &bases {
        let full = if base.is_empty() { c.text.clone() } else { format!("{base}/{}", c.text) };
        match exact(&snap, &full, want) {
            Ok(Some(p)) => return Ok(p),
            Ok(None) => {}
            Err(w) => {
                wrong.get_or_insert(w);
            }
        }
    }
    for base in &bases {
        let full = if base.is_empty() { c.text.clone() } else { format!("{base}/{}", c.text) };
        let ci = exact_ci(&snap, &full, want);
        match ci.len() {
            0 => {}
            1 => return Ok(ci.into_iter().next().expect("one")),
            _ => return Err(ambiguous(&c.raw, ci)),
        }
    }
    if !c.rooted {
        // 3. unique match in the cwd subtree; 4. unique match in the vault.
        let mut scopes = vec![cwd.clone()];
        if !cwd.is_root() {
            scopes.push(RelPath::root());
        }
        for scope in scopes {
            let m = suffix_matches(&snap, &scope, &c.text, want);
            match m.len() {
                0 => {}
                1 => return Ok(m.into_iter().next().expect("one")),
                _ => return Err(ambiguous(&c.raw, m)),
            }
        }
    }
    if let Some(w) = wrong {
        return Err(wrong_kind(&w, want));
    }
    Err(ToolError::NotFound { path: c.raw.clone(), suggestions: suggestions(&snap, &cwd, &c.text, want) })
}

/// R6 for notes (`ARCHITECTURE.md` §6.5 `resolve_note`).
pub fn resolve_note(ctx: &ToolCtx, target: &str) -> Result<RelPath, ToolError> {
    resolve(ctx, target, Want::Note)
}

/// R6 for folders; `""`/`"."` = cwd, `"/"` = root.
pub fn resolve_folder(ctx: &ToolCtx, target: &str) -> Result<RelPath, ToolError> {
    resolve(ctx, target, Want::Folder)
}

/// A NEW path (create/destination): parent resolved by R6, `missing` = folders to create (only
/// when `create_parents`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPath {
    pub path: RelPath,
    pub parent: RelPath,
    pub missing: Vec<RelPath>,
}

/// Resolves a path to create. Notes get `.md` appended when missing (another extension →
/// `NotMarkdown`). The parent must exist unless `create_parents`, in which case a parent that
/// resolves nowhere is taken relative to the root if its first segment exists there, else to `cwd`.
pub fn resolve_new(ctx: &ToolCtx, raw: &str, note: bool, create_parents: bool) -> Result<NewPath, ToolError> {
    let c = clean(ctx, raw)?;
    if c.text.is_empty() {
        return Err(ToolError::invalid("a path is required", "a path such as \"Work/Ideas.md\""));
    }
    if c.text.split('/').any(|s| s.starts_with('.') || s.eq_ignore_ascii_case("assets")) {
        return Err(ToolError::ReadOnlyPath);
    }
    let (parent_s, name) = match c.text.rsplit_once('/') {
        Some((p, n)) => (p.to_string(), n.trim().to_string()),
        None => (String::new(), c.text.trim().to_string()),
    };
    let name = if note {
        match Path::new(&name).extension().and_then(|e| e.to_str()) {
            Some(e) if e.eq_ignore_ascii_case("md") => name,
            Some(e) if e.chars().all(|c| c.is_ascii_alphanumeric()) && e.len() <= 5 && !e.chars().all(|c| c.is_ascii_digit()) => {
                return Err(ToolError::NotMarkdown);
            }
            _ => format!("{name}.md"),
        }
    } else {
        name
    };
    let snap = ctx.vault.snapshot();
    // `clean` decoded once. Escape literal percentages before resolving the parent,
    // otherwise e.g. a folder called `100%20` is silently changed to `100 `.
    let encoded = parent_s.replace('%', "%25");
    let parent_raw = if c.rooted { format!("/{encoded}") } else { encoded };
    let (parent, missing) = if parent_s.is_empty() {
        (if c.rooted { RelPath::root() } else { ctx.cwd.clone() }, Vec::new())
    } else {
        match resolve_folder(ctx, &parent_raw) {
            Ok(p) => (p, Vec::new()),
            Err(ToolError::NotFound { path, suggestions }) => {
                if !create_parents {
                    return Err(ToolError::NotFound { path, suggestions });
                }
                let first = parent_s.split('/').next().unwrap_or_default();
                let at_root = c.rooted || ctx.cwd.is_root() || rel(first).is_some_and(|f| snap.find(&f).is_some());
                let base = if at_root { RelPath::root() } else { ctx.cwd.clone() };
                let mut cur = base;
                let mut missing = Vec::new();
                for seg in parent_s.split('/') {
                    cur = cur.join(seg).map_err(|e| ToolError::invalid(e.to_string(), "a valid folder path"))?;
                    match snap.find(&cur) {
                        Some(id) if snap.node(id).kind == NodeKind::Folder => {}
                        Some(_) => return Err(wrong_kind(&cur, Want::Folder)),
                        None => missing.push(cur.clone()),
                    }
                }
                (cur, missing)
            }
            Err(e) => return Err(e),
        }
    };
    let path = parent.join(&name).map_err(|e| ToolError::invalid(e.to_string(), "a valid file name"))?;
    if note {
        check_writable_note(ctx, &path)?;
    } else {
        check_writable_folder(&path)?;
    }
    for m in &missing {
        check_writable_folder(m)?;
    }
    Ok(NewPath { path, parent, missing })
}

fn read_only_segment(p: &RelPath) -> bool {
    p.segments().any(|s| s.starts_with('.') || s.eq_ignore_ascii_case("assets"))
}

/// Writable note: inside the vault (symlinks resolved), no hidden/`assets` segment, `.md`.
pub fn check_writable_note(ctx: &ToolCtx, p: &RelPath) -> Result<(), ToolError> {
    if p.is_root() || read_only_segment(p) {
        return Err(ToolError::ReadOnlyPath);
    }
    if !p.is_markdown() {
        return Err(ToolError::NotMarkdown);
    }
    ctx.vault.abs(p).map(|_| ()).map_err(|e| match e {
        sage_vault::VaultError::OutsideVault => ToolError::OutsideVault,
        _ => ToolError::OutsideVault,
    })
}

/// Writable folder: not the root, no hidden/`assets` segment.
pub fn check_writable_folder(p: &RelPath) -> Result<(), ToolError> {
    if p.is_root() || read_only_segment(p) {
        return Err(ToolError::ReadOnlyPath);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levenshtein_basics() {
        assert_eq!(levenshtein("meetings", "meeting"), 1);
        assert_eq!(levenshtein("встречи", "встреча"), 1);
        assert_eq!(levenshtein("", "abc"), 3);
    }
}
