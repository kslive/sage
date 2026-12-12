//! Static validation of scenario files against a vault: every referenced path exists (or must not exist for creation
//! targets) at that point of the conversation, date oracles are non-empty, reference plans use real tool names,
//! suite-level coverage (≥ 60 scenarios per vault, ru + en, every mandatory case).

use crate::oracle::{nfc, Snapshot};
use crate::scenario::{Lang, Scenario, VaultKind};
use crate::util::parent;
use std::collections::BTreeSet;

/// Final tool names (ARCHITECTURE.md §6.5).
pub const TOOLS: &[&str] = &[
    "get_context", "list", "tree", "read", "search", "find_by_date", "links", "tags", "notes_with_tag", "frontmatter",
    "git_log", "git_diff", "git_show", "create_note", "edit", "append", "set_frontmatter", "add_tag", "remove_tag",
    "create_folder", "move", "rename", "delete",
];

/// Mandatory cases (WORK.md W09) → scenario ids that cover them (each must exist and be tagged `mandatory`).
pub const MANDATORY: &[(&str, &[&str])] = &[
    ("что лежит в папке Work/W/Meetings", &["ru-list-w-meetings", "en-list-w-meetings"]),
    ("что в подпапке … (от текущей папки)", &["ru-subfolder-relative", "en-subfolder-relative"]),
    ("где я? / что в этой папке?", &["ru-where-am-i", "ru-this-folder", "en-where-am-i"]),
    ("найди заметки про X за ноябрь", &["ru-topic-november", "en-topic-august"]),
    ("какие встречи были вчера в Meetings", &["ru-yesterday-meetings", "en-yesterday-meetings"]),
    ("перенеси …", &["ru-move-note"]),
    ("переименуй …", &["ru-rename-note"]),
    ("создай заметку …", &["ru-create-note", "en-create-note"]),
    ("правка строки в длинной заметке (хвост цел)", &["ru-edit-long-note", "en-edit-long-note"]),
    ("удаление → подтверждение, до одобрения ничего не удалено", &["ru-delete-confirm", "ru-delete-deny"]),
    ("уточнения («а во второй?», «да»)", &["ru-followup-second", "ru-followup-yes"]),
];

pub const MIN_SCENARIOS: usize = 60;

#[derive(Debug, Clone)]
pub struct Issue {
    pub scenario: String,
    pub problem: String,
}

struct World {
    files: BTreeSet<String>,
    dirs: BTreeSet<String>,
}

impl World {
    fn exists(&self, p: &str) -> bool {
        let p = nfc(p.trim_matches('/'));
        p.is_empty() || self.files.contains(&p) || self.dirs.contains(&p)
    }
    fn add_file(&mut self, p: &str) {
        let p = nfc(p);
        let mut d = parent(&p).to_string();
        while !d.is_empty() {
            self.dirs.insert(d.clone());
            d = parent(&d).to_string();
        }
        self.files.insert(p);
    }
    fn remove(&mut self, p: &str) {
        let p = nfc(p.trim_matches('/'));
        let prefix = format!("{p}/");
        self.files.retain(|f| *f != p && !f.starts_with(&prefix));
        self.dirs.retain(|d| *d != p && !d.starts_with(&prefix));
    }
}

pub fn validate(scenarios: &[Scenario], vault: VaultKind, snap: &Snapshot) -> Vec<Issue> {
    let mut issues = Vec::new();
    for s in scenarios.iter().filter(|s| s.vaults.contains(&vault)) {
        let mut bad = |problem: String| issues.push(Issue { scenario: s.id.clone(), problem });
        let mut w = World { files: snap.files.keys().cloned().collect(), dirs: snap.dirs.clone() };
        if !w.dirs.contains(&nfc(&s.cwd)) && !s.cwd.is_empty() {
            bad(format!("cwd {} does not exist", s.cwd));
        }
        if let Some(n) = &s.note
            && !w.files.contains(&nfc(n)) {
                bad(format!("note {n} does not exist"));
            }
        for (i, t) in s.turns.iter().enumerate() {
            let e = &t.expect;
            let at = |p: &str| format!("turn {}: {p}", i + 1);
            let targets: BTreeSet<String> = e
                .created
                .iter()
                .chain(e.created_folder.iter())
                .cloned()
                .chain(e.moved.iter().map(|m| m.to.clone()))
                .map(|p| nfc(p.trim_matches('/')))
                .collect();
            for p in e.lists.iter().chain(e.unchanged.iter()).chain(e.deleted.iter()).chain(e.confirm_paths.iter()) {
                if !w.exists(p) {
                    bad(at(&format!("{p} does not exist")));
                }
            }
            for p in &e.path {
                if !w.exists(p) && !targets.contains(&nfc(p.trim_matches('/'))) {
                    bad(at(&format!("path {p} neither exists nor is a creation target")));
                }
            }
            for p in e.created.iter().chain(e.created_folder.iter()) {
                if w.exists(p) {
                    bad(at(&format!("creation target {p} already exists")));
                }
            }
            for m in &e.moved {
                if !w.exists(&m.from) {
                    bad(at(&format!("move source {} does not exist", m.from)));
                }
                if w.exists(&m.to) {
                    bad(at(&format!("move target {} already exists", m.to)));
                }
            }
            if let Some(ed) = &e.edited {
                match snap.text(&ed.path) {
                    None if !w.exists(&ed.path) => bad(at(&format!("edited note {} does not exist", ed.path))),
                    Some(text) => {
                        for a in &ed.absent {
                            if !text.contains(a.as_str()) {
                                bad(at(&format!("edit anchor «{a}» not in {}", ed.path)));
                            }
                        }
                    }
                    None => {}
                }
            }
            if let Some(d) = &e.dates {
                if d.from > d.to {
                    bad(at("dates.from > dates.to"));
                }
                if vault == VaultKind::Replica
                    && snap.notes_in_range(d.from, d.to, d.under.as_deref(), d.keyword.as_deref()).is_empty()
                {
                    bad(at("date oracle set is empty"));
                }
            }
            for r in &t.reference {
                if !TOOLS.contains(&r.tool.as_str()) {
                    bad(at(&format!("unknown tool {}", r.tool)));
                }
                if !r.args.is_object() {
                    bad(at(&format!("reference args for {} are not an object", r.tool)));
                }
            }
            if e.writes_expected() && t.reference.is_empty() {
                bad(at("write expectation without a reference plan"));
            }
            // Apply the expected effects for the following turns.
            for c in &e.created {
                w.add_file(c);
            }
            for c in &e.created_folder {
                w.dirs.insert(nfc(c.trim_matches('/')));
            }
            for m in &e.moved {
                let from = nfc(&m.from);
                if w.files.contains(&from) {
                    w.remove(&from);
                    w.add_file(&m.to);
                } else {
                    let prefix = format!("{from}/");
                    let moved: Vec<String> = w.files.iter().filter(|f| f.starts_with(&prefix)).cloned().collect();
                    w.remove(&from);
                    w.dirs.insert(nfc(m.to.trim_matches('/')));
                    for f in moved {
                        w.add_file(&format!("{}/{}", m.to.trim_matches('/'), &f[prefix.len()..]));
                    }
                }
            }
            for d in &e.deleted {
                w.remove(d);
            }
        }
    }
    issues
}

/// Suite-level coverage problems for one vault kind.
pub fn coverage(scenarios: &[Scenario], vault: VaultKind) -> Vec<String> {
    let mut out = Vec::new();
    let on: Vec<&Scenario> = scenarios.iter().filter(|s| s.vaults.contains(&vault)).collect();
    if vault == VaultKind::Replica {
        if on.len() < MIN_SCENARIOS {
            out.push(format!("{} scenarios on {vault:?}, need ≥ {MIN_SCENARIOS}", on.len()));
        }
        for (case, ids) in MANDATORY {
            for id in *ids {
                match scenarios.iter().find(|s| s.id == *id) {
                    None => out.push(format!("mandatory case «{case}»: scenario {id} missing")),
                    Some(s) if !s.is_mandatory() => out.push(format!("scenario {id} must be tagged mandatory")),
                    _ => {}
                }
            }
        }
        for l in [Lang::Ru, Lang::En] {
            if !on.iter().any(|s| s.lang == l) {
                out.push(format!("no {l:?} scenarios"));
            }
        }
    }
    out
}
