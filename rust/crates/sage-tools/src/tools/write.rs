//! Write tools + the [`Writer`] that journals and applies every change.

use sage_vault::search::frontmatter::{self as fm, FmValue};
use sage_vault::search::links::inline_tag_spans;
use sage_vault::{Etag, NoteText, RelPath};
use serde_json::{Map, Value, json};
use std::ops::Range;

use super::{A, Confirm, Done, R, Res, vault_err};
use crate::ctx::ToolCtx;
use crate::diff;
use crate::journal::{FileRec, RecordMeta, content_hash, folder_contents};
use crate::resolve::{check_writable_note, resolve_new, resolve_note};
use crate::specs::MAX_WRITE_BYTES;
use crate::types::{AnchorMatch, ChangeId, ChangeOp, ChangeRecord, ConfirmReason, MAX_ANCHOR_MATCHES, ToolError};

/// One effect of a change, applied in order.
pub(crate) enum Step {
    Mkdir(RelPath),
    /// `before` = None → exclusive create.
    Write { path: RelPath, before: Option<NoteText>, after: String },
    Move { from: RelPath, to: RelPath, folder: bool },
    Trash { path: RelPath, folder: bool },
}

/// Journals (before applying) and applies a change, refreshes the index, builds the record.
pub(crate) struct Writer<'c, 'a> {
    ctx: &'c ToolCtx<'a>,
    call_id: &'c str,
}

impl<'c, 'a> Writer<'c, 'a> {
    pub fn new(ctx: &'c ToolCtx<'a>, call_id: &'c str) -> Result<Writer<'c, 'a>, ToolError> {
        if !ctx.permissions.writes_allowed() {
            return Err(ToolError::WritesDisabled);
        }
        Ok(Writer { ctx, call_id })
    }

    /// Applies `steps`; returns the record and the etag of the last written note.
    pub fn apply(&self, op: ChangeOp, main: RelPath, from: Option<RelPath>, steps: Vec<Step>) -> Result<(ChangeRecord, Option<Etag>), ToolError> {
        let ctx = self.ctx;
        for s in &steps {
            if let Step::Write { after, .. } = s
                && after.len() > MAX_WRITE_BYTES {
                    return Err(ToolError::TooLarge { limit: MAX_WRITE_BYTES });
                }
        }
        // 1. Journal first.
        let id = match ctx.journal {
            Some(j) => {
                let mut files = Vec::with_capacity(steps.len());
                for s in &steps {
                    files.push(match s {
                        Step::Mkdir(p) => FileRec::Mkdir { path: p.clone() },
                        Step::Write { path, before, after } => FileRec::Write {
                            path: path.clone(),
                            before: match before {
                                Some(b) => Some(j.put_blob(b.text.as_bytes()).map_err(|e| ToolError::Io(format!("journal: {e}")))?),
                                None => None,
                            },
                            after: content_hash(after.as_bytes()),
                        },
                        Step::Move { from, to, folder } => FileRec::Move {
                            from: from.clone(),
                            to: to.clone(),
                            folder: *folder,
                            after: if *folder { None } else { ctx.vault.read(from).ok().map(|t| content_hash(t.text.as_bytes())) },
                        },
                        Step::Trash { path, folder } => {
                            let (notes, folders) = if *folder { folder_contents(ctx.vault, path) } else { (vec![(path.clone(), String::new())], Vec::new()) };
                            let mut stored = Vec::with_capacity(notes.len());
                            for (p, _) in notes {
                                let t = ctx.vault.read(&p).map_err(vault_err)?;
                                stored.push((p, j.put_blob(t.text.as_bytes()).map_err(|e| ToolError::Io(format!("journal: {e}")))?));
                            }
                            FileRec::Trash { path: path.clone(), folder: *folder, notes: stored, folders }
                        }
                    });
                }
                let meta = RecordMeta { session: ctx.session.clone(), turn: ctx.turn.clone(), call_id: self.call_id.to_string() };
                Some(j.begin(&meta, op, files).map_err(|e| ToolError::Io(format!("journal: {e}")))?)
            }
            None => None,
        };
        // 2. Apply.
        let mut etag = None;
        let mut touched: Vec<RelPath> = Vec::new();
        let mut diff_preview = None;
        for (i, s) in steps.iter().enumerate() {
            let r: Result<(), ToolError> = match s {
                Step::Mkdir(p) => ctx.vault.create_folder_exact(p).map_err(vault_err),
                Step::Write { path, before, after } => {
                    let res = match before {
                        Some(b) => ctx.vault.write_atomic(path, after, Some(&b.etag)),
                        None => ctx.vault.write_new(path, after),
                    };
                    res.map(|e| {
                        etag = Some(e);
                        if diff_preview.is_none() || *path == main {
                            diff_preview = Some(diff::preview(before.as_ref().map(|b| b.text.as_str()).unwrap_or(""), after));
                        }
                    })
                    .map_err(vault_err)
                }
                Step::Move { from, to, .. } => {
                    let from_dir = from.parent().unwrap_or_else(RelPath::root);
                    let to_dir = to.parent().unwrap_or_else(RelPath::root);
                    let moved = if from_dir != to_dir { ctx.vault.move_to(from, &to_dir) } else { Ok(from.clone()) };
                    moved
                        .and_then(|cur| if cur.name() != to.name() { ctx.vault.rename(&cur, to.name()).map(|_| ()) } else { Ok(()) })
                        .map_err(vault_err)
                }
                Step::Trash { path, .. } => ctx.vault.trash_items(std::slice::from_ref(path)).map(|_| ()).map_err(vault_err),
            };
            if let Err(e) = r {
                if let (Some(j), Some(id)) = (ctx.journal, &id) {
                    j.finish(id, Err((e.to_string(), i > 0)));
                }
                self.refresh(&steps[..i]);
                return Err(e);
            }
            match s {
                Step::Mkdir(p) | Step::Write { path: p, .. } | Step::Trash { path: p, .. } => touched.push(p.clone()),
                Step::Move { from, to, .. } => {
                    touched.push(from.clone());
                    touched.push(to.clone());
                }
            }
        }
        if let (Some(j), Some(id)) = (ctx.journal, &id) {
            j.finish(id, Ok(()));
        }
        self.refresh(&steps);
        let mut also: Vec<RelPath> = touched.into_iter().filter(|p| *p != main && Some(p) != from.as_ref()).collect();
        also.dedup();
        let record = ChangeRecord {
            journaled: id.is_some(),
            id: id.unwrap_or_else(|| ChangeId(format!("unjournaled/{}", uuid::Uuid::new_v4().simple()))),
            op,
            path: main,
            from,
            also,
            diff: diff_preview,
            call_id: self.call_id.to_string(),
            turn: ctx.turn.clone(),
        };
        Ok((record, etag))
    }

    fn refresh(&self, steps: &[Step]) {
        let mut paths = Vec::new();
        for s in steps {
            match s {
                Step::Mkdir(_) => {}
                Step::Write { path, .. } => paths.push(path.clone()),
                Step::Move { from, to, .. } => {
                    paths.push(from.clone());
                    paths.push(to.clone());
                }
                Step::Trash { path, .. } => paths.push(path.clone()),
            }
        }
        if !paths.is_empty() {
            self.ctx.index.refresh(&paths);
        }
    }
}

fn exists(ctx: &ToolCtx, p: &RelPath) -> bool {
    ctx.vault.abs(p).map(|a| a.exists()).unwrap_or(false)
}

/// `name.md`, `name 2.md`, `name 3.md`, … (1.x unique naming) — first that does not exist.
fn unique_name(ctx: &ToolCtx, p: &RelPath) -> Result<RelPath, ToolError> {
    if !exists(ctx, p) {
        return Ok(p.clone());
    }
    let parent = p.parent().unwrap_or_else(RelPath::root);
    for n in 2..1000 {
        let cand = parent.join(&format!("{} {n}.md", p.stem())).map_err(vault_err)?;
        if !exists(ctx, &cand) {
            return Ok(cand);
        }
    }
    Err(ToolError::Exists(p.clone()))
}

fn lines_of(s: &str) -> usize {
    s.lines().count()
}

fn change_text(verb: &str, rec: &ChangeRecord, etag: &Option<Etag>) -> String {
    let mut t = format!("{verb} {}", rec.path);
    if let Some(d) = &rec.diff {
        t.push_str(&format!(" (+{} −{} lines)", d.added, d.removed));
    }
    if let Some(e) = etag {
        t.push_str(&format!(". New etag: {}", e.as_str()));
    }
    t.push_str(". The user sees the change and can undo it.");
    t
}

fn done_change(text: String, rec: ChangeRecord, etag: Option<Etag>, extra: Value) -> Res {
    let mut data = json!({"path": rec.path, "change_id": rec.id, "op": rec.op, "etag": etag});
    if let (Value::Object(d), Value::Object(e)) = (&mut data, extra) {
        d.extend(e);
    }
    if let Some(df) = &rec.diff {
        data["added"] = json!(df.added);
        data["removed"] = json!(df.removed);
    }
    let mut out = Done::new(text, data);
    out.change = Some(rec);
    Res::Done(out)
}

fn read_note(ctx: &ToolCtx, p: &RelPath) -> Result<NoteText, ToolError> {
    ctx.vault.read(p).map_err(vault_err)
}

fn check_etag(a: &A, t: &NoteText) -> Result<(), ToolError> {
    match a.str("expected_etag") {
        Some(e) if e != t.etag.as_str() => Err(ToolError::StaleEtag { current: t.etag.clone() }),
        _ => Ok(()),
    }
}

pub fn create_note(ctx: &ToolCtx, a: &A, call_id: &str) -> R {
    let w = Writer::new(ctx, call_id)?;
    let np = resolve_new(ctx, a.str("path").unwrap_or_default(), true, a.flag("create_parents"))?;
    let path = if exists(ctx, &np.path) {
        if a.flag("unique") { unique_name(ctx, &np.path)? } else { return Err(ToolError::Exists(np.path)) }
    } else {
        np.path.clone()
    };
    let mut content = a.text("content").unwrap_or("").to_string();
    if let Some(Value::Object(f)) = a.0.get("frontmatter")
        && !f.is_empty() {
            content = fm::apply_patch(&content, f).map_err(|e| ToolError::invalid(e, "frontmatter: {key: value}"))?;
        }
    let mut steps: Vec<Step> = np.missing.iter().cloned().map(Step::Mkdir).collect();
    steps.push(Step::Write { path: path.clone(), before: None, after: content.clone() });
    let (rec, etag) = w.apply(ChangeOp::Create, path.clone(), None, steps)?;
    let mut text = change_text("Created", &rec, &etag);
    if !np.missing.is_empty() {
        text.push_str(&format!(" Created folders: {}.", np.missing.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", ")));
    }
    Ok(done_change(text, rec, etag, json!({"lines": lines_of(&content), "created_folders": np.missing})))
}

/// Strips `  12| ` prefixes copied from `read` output (every non-empty line must have one).
fn strip_line_numbers(s: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut any = false;
    for l in s.split('\n') {
        let t = l.trim_start();
        let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && t[digits..].starts_with("| ") {
            out.push(&t[digits + 2..]);
            any = true;
        } else if digits > 0 && t[digits..] == *"|" {
            out.push("");
            any = true;
        } else if l.trim().is_empty() {
            out.push(l);
        } else {
            return None;
        }
    }
    any.then(|| out.join("\n"))
}

/// Picks one occurrence of an anchor that occurs more than once: `line` (1-based, as in `read`; the match must start
/// on or span that line) and/or `occurrence` (1-based, in note order). Ignored when the anchor is unique.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
struct AnchorHint {
    line: Option<usize>,
    occurrence: Option<usize>,
}

impl AnchorHint {
    fn of(e: &Value) -> AnchorHint {
        let n = |k: &str| e.get(k).and_then(Value::as_u64).filter(|n| *n > 0).map(|n| n as usize);
        AnchorHint { line: n("line"), occurrence: n("occurrence") }
    }
}

/// Applies one anchored replacement. Tolerates copied line numbers, `\r\n` notes, and no-break/thin spaces or
/// typographic quotes that differ between the note and the model's copy. The anchor must match exactly once — or
/// the hint must select exactly one of its matches; only the matched range changes, so everything after it stays
/// byte-identical. Several matches and no deciding hint → `AnchorNotUnique` listing each with its line.
fn replace_once(text: &str, old: &str, new: &str, hint: AnchorHint) -> Result<String, ToolError> {
    let mut tries: Vec<(String, String)> = vec![(old.to_string(), new.to_string())];
    if let Some(o) = strip_line_numbers(old) {
        // A model can copy a numbered anchor verbatim, then add a fresh unnumbered line.
        // Strip the display gutter only on the copied part. A real "12| " in the note
        // still wins via the exact match above.
        let replacement = if let Some(stripped) = strip_line_numbers(new) {
            stripped
        } else if let Some(rest) = new.strip_prefix(old).filter(|s| s.starts_with(['\r','\n'])) {
            format!("{o}{rest}")
        } else if let Some(rest) = new.strip_suffix(old).filter(|s| s.ends_with('\n')) {
            format!("{rest}{o}")
        } else {
            new.to_string()
        };
        tries.push((o, replacement));
    }
    if text.contains("\r\n") {
        let more: Vec<(String, String)> = tries.iter().map(|(o, n)| (o.replace("\r\n", "\n").replace('\n', "\r\n"), n.replace("\r\n", "\n").replace('\n', "\r\n"))).collect();
        tries.extend(more);
    }
    for (o, n) in &tries {
        if o.is_empty() {
            continue;
        }
        let hits: Vec<Range<usize>> = text.match_indices(o.as_str()).map(|(i, m)| i..i + m.len()).collect();
        if !hits.is_empty() {
            return pick(text, old, n, &hits, hint);
        }
    }
    for (o, n) in &tries {
        let hits = folded_matches(text, o);
        if !hits.is_empty() {
            return pick(text, old, n, &hits, hint);
        }
    }
    Err(ToolError::AnchorNotFound { old: old.to_string() })
}

/// 1-based line of byte offset `at`.
fn line_at(text: &str, at: usize) -> usize {
    text.as_bytes()[..at].iter().filter(|b| **b == b'\n').count() + 1
}

/// Replaces the one hit the anchor (or its hint) selects, else lists every hit.
fn pick(text: &str, old: &str, new: &str, hits: &[Range<usize>], hint: AnchorHint) -> Result<String, ToolError> {
    let chosen: Vec<&Range<usize>> = if hits.len() == 1 {
        hits.iter().collect()
    } else {
        hits.iter()
            .enumerate()
            .filter(|(i, _)| hint.occurrence.is_none_or(|k| k == i + 1))
            .filter(|(_, r)| hint.line.is_none_or(|l| (line_at(text, r.start)..=line_at(text, r.end.max(r.start + 1) - 1)).contains(&l)))
            .map(|(_, r)| r)
            .collect()
    };
    if let [r] = chosen.as_slice() {
        return Ok(format!("{}{new}{}", &text[..r.start], &text[r.end..]));
    }
    let matches = hits.iter().take(MAX_ANCHOR_MATCHES).enumerate().map(|(i, r)| AnchorMatch { occurrence: i + 1, line: line_at(text, r.start), context: context_line(text, r) }).collect();
    Err(ToolError::AnchorNotUnique { old: old.to_string(), count: hits.len(), matches })
}

/// The line holding `r.start`, clipped around the match (line start kept: it often names the paragraph).
fn context_line(text: &str, r: &Range<usize>) -> String {
    const HEAD: usize = 40;
    const BEFORE: usize = 40;
    const AFTER: usize = 80;
    let ls = text[..r.start].rfind('\n').map_or(0, |i| i + 1);
    let le = text[r.start..].find('\n').map_or(text.len(), |i| r.start + i);
    let line = text[ls..le].trim_end_matches('\r');
    let at = r.start - ls;
    let pre: Vec<char> = line[..at].chars().collect();
    let post: Vec<char> = line[at..].chars().collect();
    let mut out = String::new();
    if pre.len() > HEAD + BEFORE {
        out.extend(&pre[..HEAD]);
        out.push_str(" … ");
        out.extend(&pre[pre.len() - BEFORE..]);
    } else {
        out.extend(&pre);
    }
    out.extend(post.iter().take(AFTER));
    if post.len() > AFTER {
        out.push('…');
    }
    out
}

/// One char ↔ one char folding of spacing and quote variants (no-break / thin spaces, curly quotes).
fn fold_char(c: char) -> char {
    match c {
        '\u{a0}' | '\u{2007}' | '\u{2009}' | '\u{202f}' => ' ',
        '‘' | '’' => '\'',
        '“' | '”' | '„' => '"',
        _ => c,
    }
}

/// Byte ranges in `text` where `old` matches after folding both (empty when folding changes nothing — the exact
/// search already covered it).
fn folded_matches(text: &str, old: &str) -> Vec<Range<usize>> {
    let folded_old: String = old.chars().map(fold_char).collect();
    let mut folded = String::with_capacity(text.len());
    // (byte offset in `folded`, byte offset in `text`) of every char, plus the end.
    let mut map: Vec<(usize, usize)> = Vec::with_capacity(text.len() + 1);
    for (i, c) in text.char_indices() {
        map.push((folded.len(), i));
        folded.push(fold_char(c));
    }
    map.push((folded.len(), text.len()));
    if folded_old.is_empty() || folded_old == old && folded == text {
        return Vec::new();
    }
    let to_orig = |f: usize| map.binary_search_by_key(&f, |m| m.0).ok().map(|k| map[k].1);
    folded.match_indices(folded_old.as_str()).filter_map(|(s, m)| Some(to_orig(s)?..to_orig(s + m.len())?)).collect()
}

pub fn edit(ctx: &ToolCtx, a: &A, call_id: &str, confirmed: bool) -> R {
    let w = Writer::new(ctx, call_id)?;
    let note = resolve_note(ctx, a.str("path").unwrap_or_default())?;
    check_writable_note(ctx, &note)?;
    let t = read_note(ctx, &note)?;
    check_etag(a, &t)?;
    let (new_text, op, count) = if a.flag("replace_all") {
        let Some(content) = a.text("content") else {
            return Err(ToolError::invalid("replace_all needs `content` (the new full text)", "edit(path, replace_all: true, content, expected_etag)"));
        };
        if a.str("expected_etag").is_none() {
            return Err(ToolError::invalid("replace_all needs `expected_etag` from read", "edit(path, replace_all: true, content, expected_etag)"));
        }
        if !confirmed {
            return Ok(Res::Confirm(Confirm {
                reason: ConfirmReason::Overwrite,
                paths: vec![note.clone()],
                to: None,
                notes_inside: 0,
                etags: vec![(note.clone(), Some(t.etag.clone()))],
                summary: format!(
                    "Replace the whole text of {note} ({} lines → {} lines)",
                    lines_of(&t.text),
                    lines_of(content)
                ),
            }));
        }
        (content.to_string(), ChangeOp::Overwrite, 1)
    } else {
        let mut edits = a.0.get("edits").and_then(Value::as_array).cloned().unwrap_or_default();
        // Small models sometimes repeat the same {old, new} item; applying it twice would fail on the second copy.
        let mut seen = std::collections::HashSet::new();
        edits.retain(|e| seen.insert((e["old"].as_str().unwrap_or_default().to_string(), e["new"].as_str().unwrap_or_default().to_string(), AnchorHint::of(e))));
        if edits.is_empty() {
            return Err(ToolError::invalid(
                "give `edits: [{old, new}]` (or replace_all with content)",
                "edit(path, edits: [{old: exact existing text, new: replacement}])",
            ));
        }
        let mut cur = t.text.clone();
        for e in &edits {
            let old = e["old"].as_str().unwrap_or_default();
            let new = e["new"].as_str().unwrap_or_default();
            if old.is_empty() {
                return Err(ToolError::invalid("`old` must not be empty (use append to add text)", "edits: [{old, new}]"));
            }
            cur = replace_once(&cur, old, new, AnchorHint::of(e))?;
        }
        (cur, ChangeOp::Edit, edits.len())
    };
    if new_text == t.text {
        return Ok(Res::Done(Done::new(format!("No change: {note} already has this text."), json!({"path": note, "changed": false, "etag": t.etag}))));
    }
    let (rec, etag) = w.apply(op, note.clone(), None, vec![Step::Write { path: note, before: Some(t), after: new_text }])?;
    let verb = if op == ChangeOp::Overwrite { "Rewrote".to_string() } else { format!("Edited ({count} replacement{})", if count == 1 { "" } else { "s" }) };
    Ok(done_change(change_text(&verb, &rec, &etag), rec, etag, json!({"changed": true})))
}

/// Heading line ranges outside code fences: (level, title, line start, line end without newline).
fn headings(text: &str) -> Vec<(usize, String, usize, usize)> {
    let mut out = Vec::new();
    let mut pos = 0;
    let mut fence = false;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let t = body.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
        } else if !fence && t.starts_with('#') {
            let level = t.chars().take_while(|c| *c == '#').count();
            if level <= 6 && t[level..].starts_with([' ', '\t']) {
                out.push((level, t[level..].trim().trim_end_matches('#').trim().to_string(), pos, pos + body.len()));
            }
        }
        pos += line.len();
    }
    out
}

fn appended(text: &str, content: &str, under: Option<&str>) -> Result<String, ToolError> {
    let content = content.trim_end_matches(['\n', '\r']);
    match under {
        None => {
            let sep = if text.is_empty() || text.ends_with("\n\n") {
                ""
            } else if text.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            Ok(format!("{text}{sep}{content}\n"))
        }
        Some(h) => {
            let want = h.trim().trim_start_matches('#').trim().to_lowercase();
            let hs = headings(text);
            let found: Vec<&(usize, String, usize, usize)> = hs.iter().filter(|x| x.1.to_lowercase() == want).collect();
            let &(level, _, _, end) = match found.len() {
                0 => return Err(ToolError::AnchorNotFound { old: format!("# {h}") }),
                1 => found[0],
                n => return Err(ToolError::AnchorNotUnique { old: format!("# {h}"), count: n, matches: Vec::new() }),
            };
            let sec_end = hs.iter().find(|x| x.2 > end && x.0 <= level).map(|x| x.2).unwrap_or(text.len());
            let ins = end + text[end..sec_end].trim_end().len();
            let tail = &text[ins..];
            let nl = if tail.is_empty() { "\n" } else { "" };
            Ok(format!("{}\n{content}{nl}{tail}", &text[..ins]))
        }
    }
}

pub fn append(ctx: &ToolCtx, a: &A, call_id: &str) -> R {
    let w = Writer::new(ctx, call_id)?;
    let note = resolve_note(ctx, a.str("path").unwrap_or_default())?;
    check_writable_note(ctx, &note)?;
    let t = read_note(ctx, &note)?;
    let content = a.text("content").unwrap_or_default();
    if content.trim().is_empty() {
        return Err(ToolError::invalid("`content` is empty", "append(path, content, under_heading?)"));
    }
    let new_text = appended(&t.text, content, a.str("under_heading"))?;
    let (rec, etag) = w.apply(ChangeOp::Append, note.clone(), None, vec![Step::Write { path: note, before: Some(t), after: new_text }])?;
    let verb = match a.str("under_heading") {
        Some(h) => format!("Appended under «{h}» in"),
        None => "Appended to".into(),
    };
    Ok(done_change(change_text(&verb, &rec, &etag), rec, etag, json!({})))
}

fn write_frontmatter(ctx: &ToolCtx, w: &Writer, note: RelPath, t: NoteText, new_text: String, what: String) -> R {
    if new_text == t.text {
        return Ok(Res::Done(Done::new(format!("No change: {what} already as requested in {note}."), json!({"path": note, "changed": false}))));
    }
    let _ = ctx;
    let (rec, etag) = w.apply(ChangeOp::Frontmatter, note.clone(), None, vec![Step::Write { path: note, before: Some(t), after: new_text }])?;
    Ok(done_change(change_text(&format!("Updated {what} of"), &rec, &etag), rec, etag, json!({"changed": true})))
}

pub fn set_frontmatter(ctx: &ToolCtx, a: &A, call_id: &str) -> R {
    let w = Writer::new(ctx, call_id)?;
    let note = resolve_note(ctx, a.str("path").unwrap_or_default())?;
    check_writable_note(ctx, &note)?;
    let t = read_note(ctx, &note)?;
    let patch: Map<String, Value> = a.0.get("patch").and_then(Value::as_object).cloned().unwrap_or_default();
    if patch.is_empty() {
        return Err(ToolError::invalid("`patch` is empty", "set_frontmatter(path, patch: {key: value|null})"));
    }
    let new_text = fm::apply_patch(&t.text, &patch).map_err(|e| ToolError::invalid(e, "patch: {key: value|null}"))?;
    write_frontmatter(ctx, &w, note, t, new_text, "frontmatter".into())
}

fn fm_tags(text: &str) -> Vec<String> {
    fm::parse(text)
        .map(|f| match f.get("tags") {
            Some(FmValue::List(v)) => v.iter().filter_map(FmValue::as_text).collect(),
            Some(v) => v.as_text().map(|s| s.split(',').map(|x| x.trim().trim_start_matches('#').to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default(),
            None => Vec::new(),
        })
        .unwrap_or_default()
}

fn norm_tag(a: &A) -> Result<String, ToolError> {
    let t = a.str("tag").unwrap_or_default().trim_start_matches('#').trim().to_string();
    if t.is_empty() || t.contains(char::is_whitespace) {
        return Err(ToolError::invalid("`tag` must be one word (no spaces)", "add_tag(path, tag)"));
    }
    Ok(t)
}

pub fn add_tag(ctx: &ToolCtx, a: &A, call_id: &str) -> R {
    let w = Writer::new(ctx, call_id)?;
    let note = resolve_note(ctx, a.str("path").unwrap_or_default())?;
    check_writable_note(ctx, &note)?;
    let tag = norm_tag(a)?;
    let t = read_note(ctx, &note)?;
    let mut tags = fm_tags(&t.text);
    if tags.iter().any(|x| x.eq_ignore_ascii_case(&tag) || x.to_lowercase() == tag.to_lowercase()) {
        return Ok(Res::Done(Done::new(format!("{note} already has #{tag}."), json!({"path": note, "changed": false}))));
    }
    tags.push(tag.clone());
    let mut patch = Map::new();
    patch.insert("tags".into(), json!(tags));
    let new_text = fm::apply_patch(&t.text, &patch).map_err(ToolError::Io)?;
    write_frontmatter(ctx, &w, note, t, new_text, format!("tags (+#{tag})"))
}

pub fn remove_tag(ctx: &ToolCtx, a: &A, call_id: &str) -> R {
    let w = Writer::new(ctx, call_id)?;
    let note = resolve_note(ctx, a.str("path").unwrap_or_default())?;
    check_writable_note(ctx, &note)?;
    let tag = norm_tag(a)?.to_lowercase();
    let t = read_note(ctx, &note)?;
    // Inline #tag occurrences first (spans are in the body, after the frontmatter).
    let mut text = t.text.clone();
    let spans: Vec<std::ops::Range<usize>> =
        inline_tag_spans(&text).into_iter().map(|(r, _)| r).filter(|r| text[r.start + 1..r.end].to_lowercase() == tag).collect();
    for r in spans.into_iter().rev() {
        let start = if r.start > 0 && text.as_bytes()[r.start - 1] == b' ' { r.start - 1 } else { r.start };
        text.replace_range(start..r.end, "");
    }
    let tags = fm_tags(&text);
    let kept: Vec<String> = tags.iter().filter(|x| x.to_lowercase() != tag).cloned().collect();
    if kept.len() != tags.len() {
        let mut patch = Map::new();
        patch.insert("tags".into(), if kept.is_empty() { Value::Null } else { json!(kept) });
        text = fm::apply_patch(&text, &patch).map_err(ToolError::Io)?;
    }
    if text == t.text {
        return Ok(Res::Done(Done::new(format!("{note} has no #{tag}."), json!({"path": note, "changed": false}))));
    }
    write_frontmatter(ctx, &w, note, t, text, format!("tags (−#{tag})"))
}

pub fn create_folder(ctx: &ToolCtx, a: &A, call_id: &str) -> R {
    let w = Writer::new(ctx, call_id)?;
    let np = resolve_new(ctx, a.str("path").unwrap_or_default(), false, a.flag("create_parents"))?;
    if exists(ctx, &np.path) {
        return Err(ToolError::Exists(np.path));
    }
    let mut steps: Vec<Step> = np.missing.iter().cloned().map(Step::Mkdir).collect();
    steps.push(Step::Mkdir(np.path.clone()));
    let (rec, _) = w.apply(ChangeOp::CreateFolder, np.path.clone(), None, steps)?;
    let text = format!("Created folder {}/.", np.path);
    Ok(done_change(text, rec, None, json!({"created_folders": np.missing})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchored_replace_rules() {
        let no = AnchorHint::default();
        let t = "alpha\nbeta\ngamma\nbeta\n";
        assert_eq!(replace_once(t, "gamma", "G", no).unwrap(), "alpha\nbeta\nG\nbeta\n");
        assert!(matches!(replace_once(t, "beta", "B", no), Err(ToolError::AnchorNotUnique { count: 2, .. })));
        assert!(matches!(replace_once(t, "delta", "D", no), Err(ToolError::AnchorNotFound { .. })));
        assert_eq!(replace_once(t, "  3| gamma", "  3| G", no).unwrap(), "alpha\nbeta\nG\nbeta\n");
        assert_eq!(replace_once(t, "3| gamma", "3| gamma\nline", no).unwrap(), "alpha\nbeta\ngamma\nline\nbeta\n");
        assert_eq!(replace_once("3| literal", "3| literal", "3| literal\nline", no).unwrap(), "3| literal\nline");
        assert_eq!(replace_once(t, "3| gamma", "start\n3| gamma", no).unwrap(), "alpha\nbeta\nstart\ngamma\nbeta\n");
        assert_eq!(replace_once("a\r\nb\r\n", "a\nb", "x\ny", no).unwrap(), "x\r\ny\r\n");
        // No-break spaces / curly quotes in the note vs plain ones in the model's copy: exactly the matched range
        // changes, the rest (incl. other NBSPs) stays byte-identical; a folded anchor must still be unique.
        let n = "P-1.\u{a0}Backend discussed “risks”.\nTail\u{a0}x\n";
        assert_eq!(replace_once(n, "P-1. Backend discussed \"risks\".", "P-1. Done.", no).unwrap(), "P-1. Done.\nTail\u{a0}x\n");
        assert!(matches!(replace_once("a\u{a0}b a\u{a0}b", "a b", "c", no), Err(ToolError::AnchorNotUnique { count: 2, .. })));
    }

    #[test]
    fn ambiguous_anchor_lists_lines_and_takes_a_hint() {
        let t = "# Комитет\n\n**П-0039.** Группа согласовала план обучения.\n**П-0040.** Дизайн-группа согласовала план обучения вместе с партнёрами.\n**П-0041.** Отдел согласовала план обучения.\nХвост\u{a0}— «как был».\n";
        let old = "согласовала план обучения";
        let Err(e) = replace_once(t, old, "утвердила план обучения", AnchorHint::default()) else { panic!("must be ambiguous") };
        let ToolError::AnchorNotUnique { count, matches, .. } = &e else { panic!("{e:?}") };
        assert_eq!(*count, 3);
        assert_eq!(matches.iter().map(|m| (m.occurrence, m.line)).collect::<Vec<_>>(), [(1, 3), (2, 4), (3, 5)]);
        assert_eq!(matches[1].context, "**П-0040.** Дизайн-группа согласовала план обучения вместе с партнёрами.");
        let msg = e.to_string();
        assert!(msg.starts_with("Text to replace occurs 3 times"), "{msg}");
        assert!(msg.contains("\n  - line 4: **П-0040.** Дизайн-группа согласовала"), "{msg}");
        assert_eq!(e.to_json()["detail"]["matches"][2]["line"], 5);
        // `line` picks one; only that range changes, the tail stays byte-identical.
        let want = t.replacen("Дизайн-группа согласовала", "Дизайн-группа утвердила", 1);
        assert_eq!(replace_once(t, old, "утвердила план обучения", AnchorHint { line: Some(4), occurrence: None }).unwrap(), want);
        assert_eq!(replace_once(t, old, "утвердила план обучения", AnchorHint { line: None, occurrence: Some(2) }).unwrap(), want);
        assert_eq!(replace_once(t, old, "утвердила план обучения", AnchorHint { line: Some(4), occurrence: Some(2) }).unwrap(), want);
        // A hint that selects nothing (or contradicts itself) changes nothing and lists the matches again.
        for h in [AnchorHint { line: Some(1), occurrence: None }, AnchorHint { line: None, occurrence: Some(7) }, AnchorHint { line: Some(4), occurrence: Some(1) }] {
            assert!(matches!(replace_once(t, old, "x", h), Err(ToolError::AnchorNotUnique { count: 3, .. })), "{h:?}");
        }
        // Two matches on one line: `line` alone is not enough, `occurrence` decides.
        let two = "a x b x\nc\n";
        assert!(matches!(replace_once(two, "x", "Y", AnchorHint { line: Some(1), occurrence: None }), Err(ToolError::AnchorNotUnique { count: 2, .. })));
        assert_eq!(replace_once(two, "x", "Y", AnchorHint { line: Some(1), occurrence: Some(2) }).unwrap(), "a x b Y\nc\n");
        // A multi-line anchor matches a `line` it spans; a unique anchor ignores the hint.
        let ml = "p\nq\nr\np\nq\ns\n";
        assert_eq!(replace_once(ml, "p\nq", "P\nQ", AnchorHint { line: Some(5), occurrence: None }).unwrap(), "p\nq\nr\nP\nQ\ns\n");
        assert_eq!(replace_once(ml, "r", "R", AnchorHint { line: Some(1), occurrence: Some(9) }).unwrap(), "p\nq\nR\np\nq\ns\n");
        // Folded (NBSP) matches take hints the same way.
        assert_eq!(replace_once("a\u{a0}b\na\u{a0}b\n", "a b", "c", AnchorHint { line: Some(2), occurrence: None }).unwrap(), "a\u{a0}b\nc\n");
    }

    #[test]
    fn ambiguous_context_is_clipped_around_the_match() {
        let long = format!("**П-7.** {} согласовала {}", "слово ".repeat(40), "хвост ".repeat(40));
        let t = format!("{long}\n{long}\n");
        let Err(ToolError::AnchorNotUnique { matches, .. }) = replace_once(&t, "согласовала", "x", AnchorHint::default()) else { panic!() };
        let c = &matches[0].context;
        assert!(c.starts_with("**П-7.** слово"), "{c}");
        assert!(c.contains(" … "), "{c}");
        assert!(c.contains("согласовала"), "{c}");
        assert!(c.ends_with('…') && c.chars().count() < 180, "{c}");
    }

    #[test]
    fn append_under_heading() {
        let t = "# Top\n\n## A\ntext\n\n## B\nb\n";
        assert_eq!(appended(t, "new", Some("A")).unwrap(), "# Top\n\n## A\ntext\nnew\n\n## B\nb\n");
        assert_eq!(appended(t, "end", Some("b")).unwrap(), "# Top\n\n## A\ntext\n\n## B\nb\nend\n");
        assert_eq!(appended("## A\n## B\n", "x", Some("A")).unwrap(), "## A\nx\n## B\n");
        assert_eq!(appended("x", "y", None).unwrap(), "x\n\ny\n");
        assert_eq!(appended("x\n", "y\n", None).unwrap(), "x\n\ny\n");
        assert!(matches!(appended(t, "z", Some("nope")), Err(ToolError::AnchorNotFound { .. })));
    }
}
