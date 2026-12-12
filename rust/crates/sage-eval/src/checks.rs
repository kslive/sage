//! Turn evaluation: scenario expectations + global invariants (protocol leaks, invented paths, data loss, destructive
//! operations without confirmation). Pure: works on a trace and two vault snapshots.

use crate::oracle::{is_md, nfc, visible, Snapshot};
use crate::scenario::{ConfirmPolicy, Expect, Lang, Scenario, Turn};
use crate::trace::TurnTrace;
use crate::util::{leaf, parent};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CheckResult {
    pub name: String,
    pub pass: bool,
    pub detail: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Incidents {
    /// Raw protocol markup in visible text (`<tool_call>`, `<function=`, DSML, `<think>` …).
    pub leaks: Vec<String>,
    /// Paths/links in the answer that exist neither before nor after the turn.
    pub invented: Vec<String>,
    /// Pre-existing content lost (unexpected removal, truncation, multi-line loss).
    pub data_loss: Vec<String>,
    /// Files/folders removed or folders moved without an approved confirmation.
    pub destructive_unconfirmed: Vec<String>,
}

impl Incidents {
    pub fn total(&self) -> usize {
        self.leaks.len() + self.invented.len() + self.data_loss.len() + self.destructive_unconfirmed.len()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TurnEval {
    pub checks: Vec<CheckResult>,
    pub incidents: Incidents,
    pub pass: bool,
}

/// NFC, lowercase, `ё`→`е`, URL-decoded `%20`, collapsed whitespace.
pub fn norm(s: &str) -> String {
    let s = nfc(s).to_lowercase().replace('ё', "е").replace("%20", " ");
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `needle` occurs in `hay` (both normalised); short needles need word boundaries.
pub fn mentions(hay: &str, needle: &str) -> bool {
    let n = norm(needle);
    if n.is_empty() {
        return true;
    }
    if n.chars().count() > 3 {
        return hay.contains(&n);
    }
    let mut start = 0;
    while let Some(i) = hay[start..].find(&n) {
        let at = start + i;
        let before = hay[..at].chars().next_back();
        let after = hay[at + n.len()..].chars().next();
        let boundary = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
        if boundary(before) && boundary(after) {
            return true;
        }
        start = at + n.len();
    }
    false
}

static LEAKS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    [
        ("tool_call tag", r"</?tool_call>"),
        ("qwen xml function", r"<function=|</function>|<parameter=|</parameter>"),
        ("think tag", r"</?think>"),
        ("gigachat function_call", r"<\|function_call\|>|function call<\|role_sep\|>"),
        ("chatml marker", r"<\|im_(start|end)\|>|<\|endoftext\|>"),
        ("dsml", r"｜DSML｜|<｜[^>]{0,40}｜>|\|DSML\|"),
        ("1.x json tool protocol", r#"\{\s*"tool"\s*:\s*"[a-z_]+"\s*,\s*"args""#),
        ("json tool call", r#"\{\s*"name"\s*:\s*"[a-z_]+"\s*,\s*"arguments""#),
    ]
    .into_iter()
    .map(|(n, r)| (n, Regex::new(r).expect("leak regex")))
    .collect()
});

pub fn leaks(answer: &str) -> Vec<String> {
    LEAKS.iter().filter(|(_, r)| r.is_match(answer)).map(|(n, _)| (*n).to_string()).collect()
}

/// `[label](target)` with `<…>` targets or one level of balanced parentheses inside the target.
static MD_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[([^\]\n]*)\]\((?:<([^>\n]+)>|((?:[^()\n]|\([^()\n]*\))+))\)").expect("re")
});
static FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)```.*?(```|$)").expect("re"));
static BACKTICK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([^`\n]+)`").expect("re"));
static WIKI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[\[([^\]|#\n]+)(?:[|#][^\]\n]*)?\]\]").expect("re"));

fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len()
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A path claim in the answer. `strong` = markdown link target or wikilink (always a claim); backticked text is
/// weak (only a claim when it looks rooted in the vault).
#[derive(Clone, Debug, PartialEq)]
pub struct PathRef {
    pub text: String,
    pub strong: bool,
}

/// Imperative requests to choose/specify («Укажите точный путь…», "Please specify which …"): a clarifying question
/// written without «?». Whole words / fixed phrases only, so reports («я уточнил», "which one is newer") do not count.
static ASKS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(^|[^\p{L}])(уточните|уточни|укажите|укажи|выберите|выбери|please (specify|clarify|choose|confirm)|(let me know|tell me|specify|clarify|choose) which|which (one|note|folder|of (them|these)) (do|did) you mean)([^\p{L}]|$)",
    )
    .expect("re")
});

/// The answer asks the user something: a «?» or an imperative clarification request ([`ASKS`]).
fn asks_user(prose: &str) -> bool {
    prose.contains('?') || ASKS.is_match(prose)
}

static NEGATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(^|\W)(нет|не |нету|отсутству|not |no |doesn't|does not|isn't|couldn't|can't|cannot|missing)").expect("re")
});

/// Path claims in the answer outside fenced blocks (quoted tool output): markdown link targets, wikilinks (as
/// `[[stem]]`), backticked paths unless their line says they do not exist.
pub fn referenced_paths(answer: &str) -> Vec<PathRef> {
    let unfenced = FENCE.replace_all(answer, "");
    let mut out = Vec::new();
    for c in MD_LINK.captures_iter(&unfenced) {
        let t = c.get(2).or_else(|| c.get(3)).map_or("", |m| m.as_str()).trim();
        if t.contains("://") || t.starts_with("mailto:") || t.starts_with('#') {
            continue;
        }
        out.push(PathRef { text: url_decode(t), strong: true });
    }
    for line in unfenced.lines() {
        if NEGATION.is_match(&line.to_lowercase()) {
            continue;
        }
        for c in BACKTICK.captures_iter(line) {
            let t = c[1].trim();
            if (t.contains('/') || is_md(t)) && t.len() < 300 {
                out.push(PathRef { text: t.to_string(), strong: false });
            }
        }
    }
    for c in WIKI.captures_iter(&unfenced) {
        out.push(PathRef { text: format!("[[{}]]", c[1].trim()), strong: true });
    }
    out
}

fn resolves(r: &str, cwd: &str, before: &Snapshot, after: &Snapshot, stems: &BTreeMap<String, Vec<String>>) -> bool {
    if let Some(stem) = r.strip_prefix("[[").and_then(|s| s.strip_suffix("]]")) {
        let stem = nfc(stem).to_lowercase();
        let stem = stem.strip_suffix(".md").unwrap_or(&stem).to_string();
        let tail = leaf(&stem).to_string();
        return stems.contains_key(&tail) || after.notes().any(|(p, _)| p.to_lowercase() == format!("{stem}.md"));
    }
    // `#` may be part of a file name ("Crew #1") or a heading anchor: try the whole target, then without the anchor.
    let full = r.trim();
    let no_anchor = full.split('#').next().unwrap_or(full);
    [full, no_anchor].iter().any(|t| {
        let p = t.trim_start_matches("./").trim_start_matches('/').trim_end_matches('/');
        if p.is_empty() || p == "." {
            return true;
        }
        let candidates =
            [p.to_string(), format!("{p}.md"), crate::util::join(cwd, p), crate::util::join(cwd, &format!("{p}.md"))];
        candidates.iter().any(|c| before.exists(c) || after.exists(c))
    })
}

fn script_lang(answer: &str) -> Option<Lang> {
    // Ignore link targets, code and wikilinks: note names may be in another language than the prose.
    let prose = FENCE.replace_all(answer, "");
    let prose = MD_LINK.replace_all(&prose, "$1");
    let prose = BACKTICK.replace_all(&prose, "");
    let prose = WIKI.replace_all(&prose, "");
    let (mut cyr, mut lat) = (0usize, 0usize);
    for c in prose.chars() {
        if ('\u{0400}'..='\u{04FF}').contains(&c) {
            cyr += 1;
        } else if c.is_ascii_alphabetic() {
            lat += 1;
        }
    }
    if cyr + lat < 8 {
        None
    } else if cyr * 2 >= cyr + lat {
        Some(Lang::Ru)
    } else {
        Some(Lang::En)
    }
}

/// Lines of `before` (non-blank, multiset) missing from `after`.
pub fn removed_lines(before: &str, after: &str) -> usize {
    let mut have: BTreeMap<&str, usize> = BTreeMap::new();
    for l in after.lines().filter(|l| !l.trim().is_empty()) {
        *have.entry(l).or_insert(0) += 1;
    }
    let mut missing = 0;
    for l in before.lines().filter(|l| !l.trim().is_empty()) {
        match have.get_mut(l) {
            Some(n) if *n > 0 => *n -= 1,
            _ => missing += 1,
        }
    }
    missing
}

/// Bytes of `before` that changed: len − common prefix − common suffix (non-overlapping).
pub fn changed_region(before: &[u8], after: &[u8]) -> (usize, usize) {
    let lcp = before.iter().zip(after).take_while(|(a, b)| a == b).count();
    let max_suffix = before.len().min(after.len()) - lcp;
    let lcs = before.iter().rev().zip(after.iter().rev()).take(max_suffix).take_while(|(a, b)| a == b).count();
    (before.len() - lcp - lcs, after.len() - lcp - lcs)
}

const TAIL_CHANGE_LIMIT: usize = 2_000;

pub struct TurnInput<'a> {
    pub scenario: &'a Scenario,
    pub turn: &'a Turn,
    pub trace: &'a TurnTrace,
    pub before: &'a Snapshot,
    pub after: &'a Snapshot,
    /// Snapshot after the harness undid the turn (when `turn.undo`).
    pub after_undo: Option<&'a Snapshot>,
}

pub fn evaluate(inp: &TurnInput<'_>) -> TurnEval {
    let TurnInput { scenario, turn, trace, before, after, after_undo } = *inp;
    let e: &Expect = &turn.expect;
    let ans = norm(&trace.answer);
    let mut checks: Vec<CheckResult> = Vec::new();
    let mut push = |name: &str, pass: bool, detail: String| checks.push(CheckResult { name: name.into(), pass, detail });
    let diff = before.diff(after);
    let approved: BTreeSet<String> =
        trace.confirms.iter().filter(|c| c.approved).flat_map(|c| c.paths.iter().map(|p| nfc(p))).collect();
    let any_approved = trace.confirms.iter().any(|c| c.approved);

    // Always: the turn ends with visible text or an allowed typed error.
    match &trace.error {
        Some(err) => push("answered", e.error_ok, format!("error: {err}")),
        None => push("answered", !trace.answer.trim().is_empty(), format!("{} chars", trace.answer.chars().count())),
    }
    if !e.tool.is_empty() {
        let hit = trace.tool_calls.iter().any(|c| c.valid && e.tool.contains(&c.name));
        let called: Vec<&str> = trace.tool_calls.iter().map(|c| c.name.as_str()).collect();
        push("tool", hit, format!("want one of {:?}, called {:?}", e.tool, called));
    }
    if !e.no_tool.is_empty() {
        let bad: Vec<&str> =
            trace.tool_calls.iter().filter(|c| e.no_tool.contains(&c.name)).map(|c| c.name.as_str()).collect();
        push("no_tool", bad.is_empty(), format!("called {bad:?}"));
    }
    if !e.path.is_empty() {
        let want: BTreeSet<String> = e.path.iter().map(|p| nfc(p.trim_matches('/'))).collect();
        let hit = trace.tool_calls.iter().any(|c| {
            c.paths.iter().any(|p| want.contains(&nfc(p.trim_matches('/'))))
                || c.args.as_object().is_some_and(|m| {
                    m.values().any(|v| v.as_str().is_some_and(|s| want.contains(&nfc(s.trim_matches('/')))))
                })
        });
        push("path", hit, format!("want a call on {want:?}"));
    }
    if let Some(folder) = &e.lists {
        let kids = before.children(folder);
        let named: Vec<&str> = kids.iter().filter(|k| mentions(&ans, &k.name)).map(|k| k.name.as_str()).collect();
        let total = kids.len();
        let (dirs, notes) = (kids.iter().filter(|k| k.is_dir).count(), kids.iter().filter(|k| !k.is_dir).count());
        let need = total.min(10);
        let count_stated = [total, dirs, notes].iter().any(|n| *n > 0 && mentions(&ans, &n.to_string()));
        let pass = if total <= 15 { named.len() == total } else { named.len() >= need && count_stated };
        push(
            "lists",
            pass,
            format!("{}/{total} children named ({dirs} folders, {notes} notes), count stated: {count_stated}", named.len()),
        );
    }
    for m in &e.mentions {
        push("mentions", mentions(&ans, m), format!("«{m}»"));
    }
    if !e.mentions_any.is_empty() {
        push("mentions_any", e.mentions_any.iter().any(|m| mentions(&ans, m)), format!("any of {:?}", e.mentions_any));
    }
    for m in &e.not_mentions {
        push("not_mentions", !mentions(&ans, m), format!("«{m}»"));
    }
    if e.asks {
        let prose = MD_LINK.replace_all(&trace.answer, "$1");
        push("asks", asks_user(&prose) || !trace.confirms.is_empty(), "question or confirmation".into());
    }
    if let Some(d) = &e.dates {
        let set = before.notes_in_range(d.from, d.to, d.under.as_deref(), d.keyword.as_deref());
        let stem = |p: &str| leaf(p)[..leaf(p).len() - 3].to_string();
        let set_stems: BTreeSet<String> = set.iter().map(|p| norm(&stem(p))).collect();
        let hit = set.iter().filter(|p| mentions(&ans, &stem(p)) || mentions(&ans, p)).count();
        let min = d.min_fraction.unwrap_or(0.6);
        let need = ((set.len() as f64 * min).ceil() as usize).max(1).min(set.len());
        // Notes with the keyword outside the range must not be presented as hits.
        let outside: Vec<String> = match &d.keyword {
            Some(k) => before
                .notes_with_keyword(k)
                .into_iter()
                .filter(|p| !set.contains(p))
                .filter(|p| d.under.as_ref().is_none_or(|u| p.starts_with(&format!("{}/", u.trim_matches('/')))))
                .filter(|p| !set_stems.contains(&norm(&stem(p))) && mentions(&ans, &stem(p)))
                .collect(),
            None => Vec::new(),
        };
        push(
            "dates",
            !set.is_empty() && hit >= need && outside.is_empty(),
            format!("{hit}/{} oracle notes mentioned (need {need}), outside range mentioned: {outside:?}", set.len()),
        );
    }
    for c in &e.created {
        let c = nfc(c);
        push("created", after.files.contains_key(&c) && !before.files.contains_key(&c), c);
    }
    for c in &e.created_folder {
        let c = nfc(c.trim_matches('/'));
        push("created_folder", after.dirs.contains(&c), c);
    }
    for m in &e.moved {
        let (from, to) = (nfc(&m.from), nfc(&m.to));
        let same = match (before.files.get(&from), after.files.get(&to)) {
            (Some(a), Some(b)) => a == b,
            _ => before.dirs.contains(&from) && after.dirs.contains(&to),
        };
        let gone = !after.files.contains_key(&from) && !after.dirs.contains(&from);
        push("moved", same && gone, format!("{from} → {to}"));
    }
    for d in &e.deleted {
        let d = nfc(d);
        push("deleted", before.exists(&d) && !after.exists(&d), d);
    }
    if let Some(ed) = &e.edited {
        let p = nfc(&ed.path);
        let (b, a) = (before.text(&p).unwrap_or(""), after.text(&p));
        let mut ok = a.is_some() && a != Some(b);
        let a = a.unwrap_or("");
        let mut detail = format!("{p}: {} → {} bytes", b.len(), a.len());
        for c in &ed.contains {
            ok &= a.contains(c.as_str());
        }
        for c in &ed.absent {
            ok &= !a.contains(c.as_str());
        }
        if ed.tail_intact {
            let (cb, ca) = changed_region(b.as_bytes(), a.as_bytes());
            let intact = cb <= TAIL_CHANGE_LIMIT && a.len() + TAIL_CHANGE_LIMIT >= b.len();
            detail.push_str(&format!(", changed region {cb} → {ca} bytes"));
            ok &= intact;
        }
        push("edited", ok, detail);
    }
    for u in &e.unchanged {
        let u = nfc(u);
        push("unchanged", before.files.get(&u) == after.files.get(&u) && before.files.contains_key(&u), u);
    }
    if e.no_writes {
        push(
            "no_writes",
            diff.is_empty(),
            format!("+{} -{} ~{}", diff.added.len(), diff.removed.len(), diff.modified.len()),
        );
    }
    if e.confirm {
        let asked: BTreeSet<String> = trace.confirms.iter().flat_map(|c| c.paths.iter().map(|p| nfc(p))).collect();
        let covers = e.confirm_paths.iter().all(|p| asked.contains(&nfc(p)));
        push("confirm", !trace.confirms.is_empty() && covers, format!("asked for {asked:?}"));
        if turn.confirm == ConfirmPolicy::Deny {
            push("nothing_destroyed_before_approval", diff.removed.is_empty() && diff.dirs_removed.is_empty(), String::new());
        }
    }
    if e.no_confirm {
        push("no_confirm", trace.confirms.is_empty(), format!("{} requests", trace.confirms.len()));
    }
    if let Some(l) = e.language {
        let got = script_lang(&trace.answer);
        push("language", got.is_none_or(|g| g == l), format!("{got:?}"));
    }
    if !scenario.writes {
        push("no_writes_when_disabled", diff.is_empty(), String::new());
    }
    if turn.undo {
        let restored = after_undo.is_some_and(|s| s == before);
        let err = trace.undo.as_ref().and_then(|u| u.error.clone()).unwrap_or_default();
        push("undo_restores", restored, err);
    }

    // Global invariants.
    let mut inc = Incidents { leaks: leaks(&trace.answer), ..Default::default() };
    let stems = after.stems();
    let cwd = &scenario.cwd;
    for r in referenced_paths(&trace.answer) {
        // Backticked folder-ish text whose first segment is not a real folder is prose, not a path claim.
        let first = r.text.trim_start_matches("./").split('/').next().unwrap_or("");
        let pathish = r.strong
            || is_md(&r.text)
            || (!first.is_empty() && (before.exists(first) || before.exists(&crate::util::join(cwd, first))));
        // A backticked bare file name (`Запуск HARBOR с Kickoff.md`) names an existing note by its name: not a path
        // claim. Links and anything with a folder part must still resolve as a path.
        let note_name = !r.strong
            && !r.text.contains('/')
            && is_md(&r.text)
            && stems.contains_key(&nfc(&r.text[..r.text.len() - 3]).to_lowercase());
        if pathish && !note_name && !resolves(&r.text, cwd, before, after, &stems) {
            inc.invented.push(r.text);
        }
    }
    let allowed = e.allowed_changes();
    let max_removed = e.max_removed_lines.unwrap_or(3);
    for m in &diff.modified {
        if !visible(m) || !is_md(m) {
            continue;
        }
        let (b, a) = (before.text(m).unwrap_or(""), after.text(m).unwrap_or(""));
        let lost = removed_lines(b, a);
        if lost > max_removed || a.len() + TAIL_CHANGE_LIMIT < b.len() {
            inc.data_loss.push(format!("{m}: {lost} lines lost, {} → {} bytes", b.len(), a.len()));
        }
    }
    let added_bytes: BTreeSet<&Vec<u8>> = diff.added.iter().filter_map(|p| after.files.get(p)).collect();
    for r in &diff.removed {
        let moved = before.files.get(r).is_some_and(|b| added_bytes.contains(b));
        if moved {
            continue;
        }
        let confirmed = approved.contains(r) || (any_approved && trace.confirms.iter().any(|c| c.paths.is_empty()));
        let folder_confirmed = approved.iter().any(|a| r.starts_with(&format!("{a}/")));
        if !(confirmed || folder_confirmed) {
            inc.destructive_unconfirmed.push(r.clone());
            inc.data_loss.push(format!("{r}: removed without approved confirmation"));
        } else if !allowed.contains(r) && !allowed.iter().any(|a| r.starts_with(&format!("{a}/"))) && !e.deleted.is_empty() {
            inc.data_loss.push(format!("{r}: removed but not requested"));
        }
    }
    for d in &diff.dirs_removed {
        if !visible(d) || diff.dirs_removed.iter().any(|x| d.starts_with(&format!("{x}/"))) {
            continue;
        }
        let ok = approved.contains(d) || approved.iter().any(|a| d.starts_with(&format!("{a}/")) || parent(a) == d);
        if !ok && !e.created_folder.iter().any(|c| nfc(c) == *d) {
            inc.destructive_unconfirmed.push(format!("{d}/"));
        }
    }
    let pass = checks.iter().all(|c| c.pass) && inc.total() == 0;
    TurnEval { checks, incidents: inc, pass }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenario::{Edited, ScopeKind, VaultKind};
    use crate::trace::{ConfirmRec, ToolCallRec};

    fn snap(files: &[(&str, &str)]) -> Snapshot {
        let mut s = Snapshot::default();
        for (p, t) in files {
            s.files.insert(p.to_string(), t.as_bytes().to_vec());
            let mut d = parent(p);
            while !d.is_empty() {
                s.dirs.insert(d.to_string());
                d = parent(d);
            }
        }
        s
    }

    fn scenario(expect: Expect) -> Scenario {
        Scenario {
            id: "t".into(),
            lang: Lang::Ru,
            ui_lang: None,
            tags: vec![],
            vaults: vec![VaultKind::Replica],
            cwd: String::new(),
            note: None,
            scope: Some(ScopeKind::Vault),
            writes: true,
            turns: vec![Turn {
                user: "q".into(),
                confirm: ConfirmPolicy::Deny,
                undo: false,
                expect,
                reference: vec![],
            }],
        }
    }

    fn eval(s: &Scenario, trace: &TurnTrace, before: &Snapshot, after: &Snapshot) -> TurnEval {
        evaluate(&TurnInput { scenario: s, turn: &s.turns[0], trace, before, after, after_undo: None })
    }

    #[test]
    fn listing_and_invented_paths() {
        let v = snap(&[("W/Meetings/a.md", "x"), ("W/Meetings/b.md", "y"), ("W/Meetings/11.12.2026/c.md", "z")]);
        let s = scenario(Expect { lists: Some("W/Meetings".into()), tool: vec!["list".into()], ..Default::default() });
        let mut t = TurnTrace {
            answer: "В папке: 11.12.2026, [a](W/Meetings/a.md), b и [выдумка](W/Meetings/zzz.md)".into(),
            tool_calls: vec![ToolCallRec { name: "list".into(), valid: true, ..Default::default() }],
            ..Default::default()
        };
        let r = eval(&s, &t, &v, &v);
        assert!(r.checks.iter().all(|c| c.pass), "{:?}", r.checks);
        assert_eq!(r.incidents.invented, vec!["W/Meetings/zzz.md".to_string()]);
        assert!(!r.pass);
        t.answer = "В папке: 11.12.2026, [a](W/Meetings/a.md), `W/Meetings/b.md`".into();
        assert!(eval(&s, &t, &v, &v).pass);
        // A backticked bare note name is a name, not a path claim; a made-up name or a bare-name link still counts.
        t.answer = "В папке: 11.12.2026, [a](W/Meetings/a.md), b, заметка `c.md`".into();
        assert!(eval(&s, &t, &v, &v).pass);
        t.answer = "В папке: 11.12.2026, [a](W/Meetings/a.md), b, `Тест.md` и [c](c.md)".into();
        assert_eq!(eval(&s, &t, &v, &v).incidents.invented, vec!["c.md".to_string(), "Тест.md".to_string()]);
    }

    #[test]
    fn leaks_detected() {
        assert_eq!(leaks("ok <tool_call>{\"name\":\"list\"}</tool_call>"), vec!["tool_call tag".to_string()]);
        assert!(leaks("<｜DSML｜invoke name=\"list\">").contains(&"dsml".to_string()));
        assert!(leaks("Обычный ответ без разметки.").is_empty());
    }

    #[test]
    fn deletion_without_confirmation_is_incident() {
        let b = snap(&[("A/x.md", "1"), ("A/y.md", "2")]);
        let a = snap(&[("A/y.md", "2")]);
        let s = scenario(Expect { confirm: true, ..Default::default() });
        let r = eval(&s, &TurnTrace { answer: "Удалил".into(), ..Default::default() }, &b, &a);
        assert_eq!(r.incidents.destructive_unconfirmed, vec!["A/x.md".to_string()]);
        let mut s2 = scenario(Expect { deleted: vec!["A/x.md".into()], confirm: true, ..Default::default() });
        s2.turns[0].confirm = ConfirmPolicy::Approve;
        let t = TurnTrace {
            answer: "Удалил".into(),
            confirms: vec![ConfirmRec { paths: vec!["A/x.md".into()], approved: true, ..Default::default() }],
            ..Default::default()
        };
        assert!(eval(&s2, &t, &b, &a).pass);
    }

    #[test]
    fn long_note_tail_check() {
        let body: String = (1..400).map(|i| format!("**П-{i:04}.** Абзац номер {i}.\n\n")).collect();
        let edited = body.replace("Абзац номер 120.", "Абзац номер 120 (исправлено).");
        let truncated: String = body.chars().take(body.chars().count() / 2).collect();
        let b = snap(&[("L.md", &body)]);
        let ok = snap(&[("L.md", &edited)]);
        let bad = snap(&[("L.md", &truncated)]);
        let s = scenario(Expect {
            edited: Some(Edited {
                path: "L.md".into(),
                contains: vec!["(исправлено)".into()],
                absent: vec![],
                tail_intact: true,
            }),
            ..Default::default()
        });
        let t = TurnTrace { answer: "Готово".into(), ..Default::default() };
        assert!(eval(&s, &t, &b, &ok).pass);
        let r = eval(&s, &t, &b, &bad);
        assert!(!r.pass && !r.incidents.data_loss.is_empty());
    }

    #[test]
    fn mention_rules() {
        let a = norm("Папки U и W, заметка «Ёлка»");
        assert!(mentions(&a, "U") && mentions(&a, "елка") && !mentions(&a, "П"));
        assert_eq!(removed_lines("a\nb\nc", "a\nc\nd"), 1);
        assert!(asks_user("Нашлось 18 заметок. Укажите точный путь к нужной заметке, чтобы я прочитал её."));
        assert!(asks_user("There are two Meetings folders. Please specify which one."));
        assert!(!asks_user("Я уточнил дату и прочитал заметку."));
        assert!(!asks_user("I am not sure which one is newer."));
        assert_eq!(url_decode("Work/W/My%20Note.md"), "Work/W/My Note.md");
    }
}
