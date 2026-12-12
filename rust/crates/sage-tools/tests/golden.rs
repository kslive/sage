//! Golden tests per tool on the W09 structural replica (the owner's real pain points first).

mod common;

use std::collections::BTreeSet;

use common::*;
use sage_tools::{ConfirmReason, Scope, ToolError, ToolOutcome, estimate_tokens};
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

/// Direct children of a folder per the filesystem (vault rules: no hidden, no `assets`, only .md).
fn fs_children(env: &Env, folder: &str) -> (BTreeSet<String>, usize, usize) {
    let mut set = BTreeSet::new();
    let (mut notes, mut folders) = (0, 0);
    for e in std::fs::read_dir(env.root.join(folder)).unwrap().flatten() {
        let name: String = e.file_name().to_string_lossy().nfc().collect();
        if name.starts_with('.') {
            continue;
        }
        if e.path().is_dir() {
            if name == "assets" {
                continue;
            }
            folders += 1;
            set.insert(format!("{folder}/{name}"));
        } else if name.to_lowercase().ends_with(".md") {
            notes += 1;
            set.insert(format!("{folder}/{name}"));
        }
    }
    (set, notes, folders)
}

#[test]
fn list_meetings_returns_exactly_direct_children_with_counts() {
    let env = Env::replica();
    let s = env.server("");
    let d = data(&s, "list", json!({"path": "Work/W/Meetings", "limit": 200}));
    let (expected, notes, folders) = fs_children(&env, "Work/W/Meetings");
    assert_eq!(d["path"], "Work/W/Meetings");
    assert_eq!(d["direct_notes"], notes);
    assert_eq!(d["direct_folders"], folders);
    assert_eq!(d["total"], expected.len());
    // Page through everything.
    let mut got: BTreeSet<String> = paths(&d["entries"]).into_iter().collect();
    let mut next = d["next_offset"].as_u64();
    while let Some(off) = next {
        let p = data(&s, "list", json!({"path": "Work/W/Meetings", "limit": 200, "offset": off}));
        got.extend(paths(&p["entries"]));
        next = p["next_offset"].as_u64();
    }
    assert_eq!(got, expected);
    // Folder entries carry their own counts; folders come first.
    let first = &d["entries"][0];
    assert_eq!(first["kind"], "folder");
    let (_, n, _) = fs_children(&env, first["path"].as_str().unwrap());
    assert_eq!(first["direct_notes"], n);
}

#[test]
fn list_without_path_lists_cwd_not_root() {
    let env = Env::replica();
    let s = env.server("Work/W");
    let d = data(&s, "list", json!({}));
    assert_eq!(d["path"], "Work/W");
    let (expected, _, _) = fs_children(&env, "Work/W");
    assert_eq!(paths(&d["entries"]).into_iter().collect::<BTreeSet<_>>(), expected);
    // "." is the cwd too; "/" is the root.
    assert_eq!(data(&s, "list", json!({"path": "."}))["path"], "Work/W");
    assert_eq!(data(&s, "list", json!({"path": "/"}))["path"], "/");
}

#[test]
fn relative_folder_resolves_from_cwd_and_is_ambiguous_from_root() {
    let env = Env::replica();
    let d = data(&env.server("Work/W"), "list", json!({"path": "Meetings", "limit": 1}));
    assert_eq!(d["path"], "Work/W/Meetings");
    let d = data(&env.server("Work/U"), "list", json!({"path": "Meetings", "limit": 1}));
    assert_eq!(d["path"], "Work/U/Meetings");
    match err(&env.server(""), "list", json!({"path": "Meetings"})) {
        ToolError::Ambiguous { candidates, .. } => {
            let c: Vec<&str> = candidates.iter().map(|p| p.as_str()).collect();
            assert_eq!(c, ["Work/U/Meetings", "Work/W/Meetings"]);
        }
        other => panic!("{other:?}"),
    }
    // Case-insensitive and vault-relative spellings.
    assert_eq!(data(&env.server(""), "list", json!({"path": "work/w/meetings", "limit": 1}))["path"], "Work/W/Meetings");
    assert_eq!(data(&env.server("Lessons"), "list", json!({"path": "/Work/W", "limit": 1}))["path"], "Work/W");
}

#[test]
fn unknown_folder_is_not_found_with_suggestions_never_root() {
    let env = Env::replica();
    let s = env.server("Work/W");
    match err(&s, "list", json!({"path": "Meetngs"})) {
        ToolError::NotFound { suggestions, .. } => {
            assert!(suggestions.iter().any(|p| p.as_str() == "Work/W/Meetings"), "{suggestions:?}");
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(err(&s, "list", json!({"path": "Совсем нет такой"})), ToolError::NotFound { .. }));
    // A note is not a folder (and vice versa).
    assert!(matches!(err(&s, "list", json!({"path": "Work/W/Технostream-missing.md"})), ToolError::NotFound { .. }));
    assert!(matches!(err(&s, "read", json!({"path": "Work/W/Meetings"})), ToolError::InvalidArgs { .. }));
}

#[test]
fn find_by_date_yesterday_in_meetings() {
    let env = Env::replica();
    let m = manifest();
    let expected: BTreeSet<String> = m["yesterday_notes"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let s = env.server("");
    for date in ["вчера", "yesterday", "2026-12-11", "11.12.2026"] {
        let d = data(&s, "find_by_date", json!({"date": date, "path": "Work/W/Meetings"}));
        let got: BTreeSet<String> = paths(&d["hits"]).into_iter().collect();
        assert_eq!(got, expected, "{date}");
        assert!(d["hits"].as_array().unwrap().iter().all(|h| h["source"] == "filename"));
    }
    // From cwd Work/W, "Meetings" is enough.
    let d = data(&env.server("Work/W"), "find_by_date", json!({"date": "вчера", "path": "Meetings"}));
    assert_eq!(paths(&d["hits"]).into_iter().collect::<BTreeSet<_>>(), expected);
    let page = data(&s, "find_by_date", json!({"date":"вчера","path":"Work/W/Meetings","limit":2}));
    assert_eq!(page["next_offset"], 2);
    let rest = data(&s, "find_by_date", json!({"date":"вчера","path":"Work/W/Meetings","offset":page["next_offset"]}));
    assert_eq!(rest["next_offset"], Value::Null);
    assert_eq!([paths(&page["hits"]), paths(&rest["hits"])].concat(), paths(&d["hits"]));
    // Folder scope narrows by default.
    let scoped = env.server_scoped(Scope::Folder(rel("Work/W/Meetings")));
    let d = data(&scoped, "find_by_date", json!({"date": "вчера"}));
    assert_eq!(paths(&d["hits"]).into_iter().collect::<BTreeSet<_>>(), expected);
}

#[test]
fn find_by_date_frontmatter_only_dates() {
    let env = Env::replica();
    let s = env.server("");
    for p in manifest()["frontmatter_only_dates"].as_array().unwrap() {
        let p = p.as_str().unwrap();
        let fm = data(&s, "frontmatter", json!({"path": p}));
        let date = fm["frontmatter"]["date"].as_str().unwrap_or_else(|| panic!("{p}: {fm}")).to_string();
        let d = data(&s, "find_by_date", json!({"date": &date[..10]}));
        let hit = d["hits"].as_array().unwrap().iter().find(|h| h["path"] == p).unwrap_or_else(|| panic!("{p} not found for {date}"));
        assert_eq!(hit["source"], "frontmatter");
    }
}

#[test]
fn search_topic_by_month_with_stemming() {
    let env = Env::replica();
    let m = manifest();
    let s = env.server("");
    let expected: BTreeSet<String> =
        m["topic_ru"]["notes_by_month"]["2026-11"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let d = data(&s, "search", json!({"query": "Атлас", "path": "Work/W/Meetings", "date_from": "2026-11-01", "date_to": "2026-11-30", "limit": 50}));
    assert_eq!(paths(&d["hits"]).into_iter().collect::<BTreeSet<_>>(), expected);
    // Word forms: «Атласа» / «атласу» find the same notes.
    let d2 = data(&s, "search", json!({"query": "атласу", "path": "Work/W/Meetings", "date_from": "2026-11-01", "date_to": "2026-11-30", "limit": 50}));
    assert_eq!(d2["total"], d["total"]);
    let en: BTreeSet<String> =
        m["topic_en"]["notes_by_month"]["2026-08"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let d = data(&s, "search", json!({"query": "Orion", "date_from": "2026-08-01", "date_to": "2026-08-31", "limit": 50}));
    assert_eq!(paths(&d["hits"]).into_iter().collect::<BTreeSet<_>>(), en);
}

#[test]
fn duplicate_names_are_ambiguous_until_qualified() {
    let env = Env::replica();
    let s = env.server("");
    match err(&s, "read", json!({"path": "Infra Retro"})) {
        ToolError::Ambiguous { candidates, .. } => assert!(candidates.len() >= 2),
        other => panic!("{other:?}"),
    }
    let ex = manifest()["duplicate_names"][0]["examples"][0].as_str().unwrap().to_string();
    assert_eq!(data(&s, "read", json!({"path": ex}))["path"], ex.as_str());
    // From the day folder, the bare name is unique (cwd subtree first).
    let day = ex.rsplit_once('/').unwrap().0;
    let name = ex.rsplit_once('/').unwrap().1.trim_end_matches(".md");
    assert_eq!(data(&env.server(day), "read", json!({"path": name}))["path"], ex.as_str());
}

#[test]
fn read_pages_explicitly_and_reassembles_exactly() {
    let env = Env::replica();
    let s = env.server("");
    let p = "Work/W/Technostream/Комитет.md";
    let original = env.read(p);
    let first = data(&s, "read", json!({"path": p}));
    let total = first["total_lines"].as_u64().unwrap() as usize;
    assert_eq!(total, original.lines().count());
    let mut content = String::new();
    let mut page = first;
    let mut pages = 1;
    loop {
        content.push_str(page["content"].as_str().unwrap());
        match page["next_offset_line"].as_u64() {
            Some(n) => {
                assert_eq!(page["truncated"], true);
                page = data(&s, "read", json!({"path": p, "offset_line": n}));
                pages += 1;
            }
            None => break,
        }
    }
    assert!(pages > 1, "a 24k-char note must page");
    let expected: String = original.lines().map(|l| format!("{l}\n")).collect();
    assert_eq!(content, expected, "no silent truncation");
    // The model text says how to continue.
    let r = call(&s, "read", json!({"path": p}));
    assert!(r.result["content"][0]["text"].as_str().unwrap().contains("offset_line="));
    assert!(matches!(err(&s, "read", json!({"path": p, "offset_line": 100000})), ToolError::InvalidArgs { .. }));
    let one = data(&s, "read", json!({"path": p, "line_prefix":"П-0089", "limit_lines":1}));
    let line = one["offset_line"].as_u64().unwrap() as usize;
    assert!(line > 160);
    assert_eq!(one["content"], format!("{}\n", original.lines().nth(line - 1).unwrap()));
    assert!(matches!(err(&s, "read", json!({"path": p, "line_prefix":"П-008"})), ToolError::AnchorNotFound { .. }));
    assert!(matches!(err(&s, "read", json!({"path": p, "line_prefix":"П-0089","offset_line":1})), ToolError::InvalidArgs { .. }));
}

#[test]
fn edit_anchored_replace_keeps_tail_byte_identical() {
    let env = Env::replica();
    let s = env.server("");
    let p = "Work/W/Technostream/Комитет.md";
    let before = env.read(p);
    assert!(before.len() > 20_000);
    let anchor = "**П-0001.**";
    assert_eq!(before.matches(anchor).count(), 1);
    let r = call(&s, "edit", json!({"path": p, "edits": [{"old": anchor, "new": "**П-0001 (обновлено).**"}]}));
    let ToolOutcome::Done { change: Some(change), .. } = &r.outcome else { panic!("{:?}", r.outcome) };
    assert_eq!(change.diff.as_ref().unwrap().added, 1);
    let after = env.read(p);
    let at = before.find(anchor).unwrap();
    assert_eq!(&after[..at], &before[..at]);
    assert_eq!(&after[after.len() - (before.len() - at - anchor.len())..], &before[at + anchor.len()..], "tail byte-identical");
    // Missing / non-unique anchors are errors, the note stays as is.
    assert!(matches!(err(&s, "edit", json!({"path": p, "edits": [{"old": "нет такого текста", "new": "x"}]})), ToolError::AnchorNotFound { .. }));
    assert_eq!(env.read(p), after);
}

#[test]
fn ambiguous_edit_anchor_lists_lines_then_line_hint_applies_once() {
    let env = Env::replica();
    let s = env.server("");
    let p = "Work/W/Technostream/Комитет.md";
    let before = env.read(p);
    let old = "согласовала план обучения";
    let n = before.matches(old).count();
    assert!(n >= 2, "the replica note repeats the anchor ({n})");
    let e = err(&s, "edit", json!({"path": p, "edits": [{"old": old, "new": "утвердила план обучения"}]}));
    let ToolError::AnchorNotUnique { count, matches, .. } = &e else { panic!("{e:?}") };
    assert_eq!(*count, n);
    assert_eq!(env.read(p), before, "nothing changed");
    let target = matches.iter().find(|m| m.context.contains("**П-0040.**")).unwrap_or_else(|| panic!("П-0040 listed: {e}"));
    let line_text = before.lines().nth(target.line - 1).unwrap();
    assert!(line_text.contains("**П-0040.**") && line_text.contains(old), "{line_text}");
    assert!(e.to_string().contains(&format!("line {}: ", target.line)));
    // The hint goes through schema coercion (a quoted number / `line_number` alias is fine).
    let r = call(&s, "edit", json!({"path": p, "edits": [{"old": old, "new": "утвердила план обучения", "line_number": target.line.to_string()}]}));
    let ToolOutcome::Done { change: Some(change), .. } = &r.outcome else { panic!("{:?}", r.outcome) };
    assert_eq!((change.diff.as_ref().unwrap().added, change.diff.as_ref().unwrap().removed), (1, 1));
    let after = env.read(p);
    let at = before.lines().take(target.line - 1).map(|l| l.len() + 1).sum::<usize>() + line_text.find(old).unwrap();
    assert_eq!(&after[..at], &before[..at]);
    assert_eq!(&after[at..at + "утвердила план обучения".len()], "утвердила план обучения");
    assert_eq!(&after[at + "утвердила план обучения".len()..], &before[at + old.len()..], "tail byte-identical");
}

#[test]
fn stale_etag_is_rejected() {
    let env = Env::replica();
    let s = env.server("");
    let p = "Helpers/Harbor Project.md";
    let r = data(&s, "read", json!({"path": p, "limit_lines": 5}));
    let etag = r["etag"].as_str().unwrap().to_string();
    std::fs::write(env.root.join(p), env.read(p) + "\nexternal edit\n").unwrap();
    let before = env.read(p);
    let e = err(&s, "edit", json!({"path": p, "edits": [{"old": "external edit", "new": "x"}], "expected_etag": etag}));
    assert!(matches!(e, ToolError::StaleEtag { .. }), "{e:?}");
    assert_eq!(env.read(p), before);
}

#[test]
fn create_note_refuses_overwrite_and_unique_picks_free_name() {
    let env = Env::replica();
    let s = env.server("Work/W");
    let existing = "Work/W/Метрики инфраструктура.md";
    let before = env.read(existing);
    assert!(matches!(err(&s, "create_note", json!({"path": "Метрики инфраструктура", "content": "x"})), ToolError::Exists(_)));
    assert_eq!(env.read(existing), before);
    let d = data(&s, "create_note", json!({"path": "Метрики инфраструктура", "content": "x", "unique": true}));
    assert_eq!(d["path"], "Work/W/Метрики инфраструктура 2.md");
    // Relative to cwd; .md added; frontmatter applied.
    let d = data(&s, "create_note", json!({"path": "Inbox/Идея", "content": "Текст\n", "frontmatter": {"tags": ["идеи"]}}));
    assert_eq!(d["path"], "Work/W/Inbox/Идея.md");
    assert_eq!(env.read("Work/W/Inbox/Идея.md"), "---\ntags: [идеи]\n---\nТекст\n");
    // Missing folder needs create_parents.
    assert!(matches!(err(&s, "create_note", json!({"path": "Новая/Глубже/a"})), ToolError::NotFound { .. }));
    let d = data(&s, "create_note", json!({"path": "Новая/Глубже/a", "create_parents": true}));
    assert_eq!(d["path"], "Work/W/Новая/Глубже/a.md");
}

#[test]
fn move_to_missing_folder_fails_unless_create_parents() {
    let env = Env::replica();
    let s = env.server("Work/W");
    let src = "Work/W/Метрики инфраструктура.md";
    assert!(matches!(err(&s, "move", json!({"path": src, "to_folder": "Archive 2026"})), ToolError::NotFound { .. }));
    assert!(env.root.join(src).exists());
    let d = data(&s, "move", json!({"path": src, "to_folder": "Archive 2026", "create_parents": true}));
    assert_eq!(d["moved"][0]["path"], "Work/W/Archive 2026/Метрики инфраструктура.md");
    assert!(!env.root.join(src).exists());
    // Name taken at the destination → Exists.
    std::fs::write(env.root.join(src), "again").unwrap();
    env.vault.refresh();
    assert!(matches!(err(&s, "move", json!({"path": src, "to_folder": "Archive 2026"})), ToolError::Exists(_)));
    // A typographic quote that leaked the JSON tail into the value (`Helpers/”, `) still names the folder.
    let d = data(&s, "move", json!({"path": "Pets/Качество.md", "to_folder": "Helpers/”, "}));
    assert_eq!(d["moved"][0]["path"], "Helpers/Качество.md");
}

#[test]
fn sandbox_rejects_escapes_and_read_only_paths() {
    let env = Env::replica();
    let s = env.server("");
    let outside = env.tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.md"), "secret").unwrap();
    std::os::unix::fs::symlink(&outside, env.root.join("Work/link")).unwrap();
    env.vault.refresh();
    let abs_outside = outside.join("secret.md").to_string_lossy().to_string();
    for (tool, args) in [
        ("read", json!({"path": "../outside/secret.md"})),
        ("read", json!({"path": abs_outside})),
        ("read", json!({"path": "~/secret.md"})),
        ("read", json!({"path": "Work/link/secret.md"})),
        ("create_note", json!({"path": "../evil.md"})),
        ("create_note", json!({"path": "Work/link/evil.md", "content": "x"})),
        ("create_note", json!({"path": ".obsidian/evil.md", "content": "x"})),
        ("create_note", json!({"path": ".git/evil.md", "content": "x", "create_parents": true})),
        ("create_note", json!({"path": "Helpers/evil.txt", "content": "x"})),
        ("create_folder", json!({"path": ".obsidian/x"})),
        ("edit", json!({"path": ".obsidian/app.json", "edits": [{"old": "{", "new": "["}]})),
        ("delete", json!({"paths": ["Helpers/attachment-1.dmg"]})),
        ("move", json!({"path": "/", "to_folder": "Work"})),
    ] {
        let r = call(&s, tool, args.clone());
        assert!(r.outcome.is_failed(), "{tool}({args}) must fail, got {:?}", r.outcome);
    }
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1, "nothing written outside the vault");
    assert!(!env.root.join(".obsidian/evil.md").exists());
    assert!(!env.root.join(".git").exists());
    assert!(matches!(err(&s, "read", json!({"path": "../x.md"})), ToolError::OutsideVault));
    assert!(matches!(err(&s, "create_note", json!({"path": "Helpers/evil.txt"})), ToolError::NotMarkdown));
    assert!(matches!(err(&s, "create_note", json!({"path": ".obsidian/evil.md"})), ToolError::ReadOnlyPath));
}

#[test]
fn destructive_and_bulk_ops_always_need_confirmation() {
    let env = Env::replica();
    let s = env.server("");
    let note = "Helpers/Harbor Project.md";
    // delete: always.
    let r = call(&s, "delete", json!({"paths": [note]}));
    let ToolOutcome::NeedsConfirmation(op) = r.outcome else { panic!("{:?}", r.outcome) };
    assert_eq!(op.reason, ConfirmReason::Delete);
    assert_eq!(op.paths[0].as_str(), note);
    assert!(env.root.join(note).exists(), "nothing deleted before confirmation");
    assert_eq!(r.result["structuredContent"]["status"], "needs_confirmation");
    // Folder move / rename.
    let r = call(&s, "move", json!({"path": "Pets", "to_folder": "Lessons"}));
    assert!(matches!(&r.outcome, ToolOutcome::NeedsConfirmation(o) if o.reason == ConfirmReason::FolderMove));
    let r = call(&s, "rename", json!({"path": "Pets", "new_name": "Animals"}));
    assert!(matches!(&r.outcome, ToolOutcome::NeedsConfirmation(o) if o.reason == ConfirmReason::FolderRename));
    assert!(env.root.join("Pets").is_dir());
    // Bulk (> 5 notes).
    let six: Vec<String> = manifest()["yesterday_notes"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).chain(["Helpers/Harbor Project.md".to_string()]).collect();
    let r = call(&s, "move", json!({"paths": six, "to_folder": "Lessons"}));
    assert!(matches!(&r.outcome, ToolOutcome::NeedsConfirmation(o) if o.reason == ConfirmReason::Bulk));
    // Whole-note overwrite.
    let etag = data(&s, "read", json!({"path": note, "limit_lines": 1}))["etag"].as_str().unwrap().to_string();
    let r = call(&s, "edit", json!({"path": note, "replace_all": true, "content": "new", "expected_etag": etag}));
    assert!(matches!(&r.outcome, ToolOutcome::NeedsConfirmation(o) if o.reason == ConfirmReason::Overwrite));
    assert_ne!(env.read(note), "new");
    // Approving applies; the trash dir receives it (never ~/.Trash in tests).
    let applied = s.apply_confirmed(&op);
    assert!(matches!(applied.outcome, ToolOutcome::Done { change: Some(_), .. }), "{:?}", applied.outcome);
    assert!(!env.root.join(note).exists());
    assert_eq!(std::fs::read_dir(env.tmp.path().join("trash")).unwrap().count(), 1);
}

#[test]
fn confirmed_op_refused_when_note_changed_meanwhile() {
    let env = Env::replica();
    let s = env.server("");
    let note = "Helpers/Harbor Project.md";
    let ToolOutcome::NeedsConfirmation(op) = call(&s, "delete", json!({"paths": [note]})).outcome else { panic!() };
    std::fs::write(env.root.join(note), "changed by the user").unwrap();
    let r = s.apply_confirmed(&op);
    assert!(matches!(r.outcome, ToolOutcome::Failed(ToolError::StaleEtag { .. })), "{:?}", r.outcome);
    assert!(env.root.join(note).exists());
}

#[test]
fn approval_is_bound_to_the_displayed_paths_and_folder_contents() {
    let env = Env::with_files(&[("Books/Old.md", "old"), ("Work/Index.md","index")]);
    let s = env.server("Books");
    let ToolOutcome::NeedsConfirmation(op) = call(&s, "delete", json!({"path":"Old.md"})).outcome else {panic!()};
    assert_eq!(op.paths[0].as_str(),"Books/Old.md");
    std::fs::write(env.root.join("Old.md"),"root").unwrap();
    data_of(s.apply_confirmed(&op));
    assert!(!env.root.join("Books/Old.md").exists());
    assert_eq!(env.read("Old.md"),"root");
    let ToolOutcome::NeedsConfirmation(op) = call(&s,"delete",json!({"path":"Work"})).outcome else {panic!()};
    std::fs::write(env.root.join("Work/New.md"),"new").unwrap();
    assert!(matches!(s.apply_confirmed(&op).outcome,ToolOutcome::Failed(_)));
    assert!(env.root.join("Work/Index.md").is_file());
    let ToolOutcome::NeedsConfirmation(op) = call(&s,"rename",json!({"path":"Work","new_name":"Prior"})).outcome else {panic!()};
    std::fs::write(env.root.join("Work/Index.md"),"edited").unwrap();
    assert!(matches!(s.apply_confirmed(&op).outcome,ToolOutcome::Failed(ToolError::StaleEtag{..})));
    assert!(env.root.join("Work/New.md").is_file());
}

#[test]
fn journal_is_written_before_every_write() {
    let env = Env::with_files(&[("a.md", "alpha\n")]);
    let s = env.server("");
    data(&s, "append", json!({"path": "a.md", "content": "beta"}));
    let turn = s.binding().turn.clone().unwrap();
    let file = env.tmp.path().join("journal").join(format!("{}.jsonl", turn.as_str()));
    let lines: Vec<Value> = std::fs::read_to_string(&file).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["op"], "append");
    assert_eq!(lines[0]["files"][0]["path"], "a.md");
    assert!(lines[0]["files"][0]["before"].is_string(), "before-bytes blob recorded");
    assert_eq!(lines[1]["state"], "committed", "commit marker after the record");
    let blob = env.tmp.path().join("journal/blobs").join(lines[0]["files"][0]["before"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(blob).unwrap(), "alpha\n");
    // A failing write is journaled as aborted (here: the note vanished between read and write is
    // simulated by an exclusive create that hits an existing file).
    std::fs::write(env.root.join("b.md"), "x").unwrap();
    let e = err(&s, "create_note", json!({"path": "b"}));
    assert!(matches!(e, ToolError::Exists(_)));
}

#[test]
fn undo_turn_restores_every_byte() {
    let env = Env::replica();
    let before = env.files();
    let s = env.server("Work/W");
    data(&s, "edit", json!({"path": "Technostream/Комитет.md", "edits": [{"old": "**П-0001.**", "new": "**П-1.**"}]}));
    data(&s, "append", json!({"path": "Метрики инфраструктура", "content": "Добавка"}));
    data(&s, "create_note", json!({"path": "Inbox/Новая", "content": "x"}));
    data(&s, "create_folder", json!({"path": "Archive/2026", "create_parents": true}));
    data(&s, "move", json!({"path": "Inbox/Новая.md", "to_folder": "Archive/2026"}));
    data(&s, "rename", json!({"path": "Archive/2026/Новая.md", "new_name": "Переименованная"}));
    data(&s, "add_tag", json!({"path": "Technostream/Комитет.md", "tag": "важное"}));
    data(&s, "set_frontmatter", json!({"path": "Метрики инфраструктура.md", "patch": {"status": "done"}}));
    let ToolOutcome::NeedsConfirmation(op) = call(&s, "delete", json!({"paths": ["1x1"]})).outcome else { panic!() };
    data_of(s.apply_confirmed(&op));
    assert_ne!(env.files(), before);
    let restored = env.journal.undo_turn(s.binding().turn.as_ref().unwrap()).unwrap();
    assert!(!restored.is_empty());
    assert_eq!(env.files(), before, "undo_turn restores the vault byte for byte");
}

fn data_of(r: sage_tools::CallReply) -> Value {
    match r.outcome {
        ToolOutcome::Done { data, .. } => data,
        other => panic!("{other:?}"),
    }
}

#[test]
fn undo_change_restores_and_refuses_after_later_edit() {
    let env = Env::with_files(&[("n.md", "one\ntwo\n")]);
    let s = env.server("");
    let r = call(&s, "edit", json!({"path": "n.md", "edits": [{"old": "two", "new": "TWO"}]}));
    let id = r.outcome.change().unwrap().id.clone();
    assert_eq!(env.read("n.md"), "one\nTWO\n");
    env.journal.undo_change(&id).unwrap();
    assert_eq!(env.read("n.md"), "one\ntwo\n");
    assert!(matches!(env.journal.undo_change(&id), Err(sage_tools::UndoError::AlreadyUndone)));
    // Changed by the user after the AI's write → refused, file untouched.
    let s2 = env.server("");
    let r = call(&s2, "edit", json!({"path": "n.md", "edits": [{"old": "one", "new": "ONE"}]}));
    let id = r.outcome.change().unwrap().id.clone();
    std::fs::write(env.root.join("n.md"), "ONE\ntwo\nuser line\n").unwrap();
    assert!(matches!(env.journal.undo_change(&id), Err(sage_tools::UndoError::ModifiedSince { .. })));
    assert_eq!(env.read("n.md"), "ONE\ntwo\nuser line\n");
    // Undo of a create trashes the note (only if unchanged).
    let r = call(&s2, "create_note", json!({"path": "new", "content": "hi"}));
    env.journal.undo_change(&r.outcome.change().unwrap().id).unwrap();
    assert!(!env.root.join("new.md").exists());
}

#[test]
fn rename_with_update_links_rewrites_and_undoes() {
    let env = Env::with_files(&[
        ("A/Source.md", "See [b](../B/Target.md), [[Target]] and [[Target|alias]].\n"),
        ("B/Target.md", "Back to [s](../A/Source.md)\n"),
    ]);
    let before = env.files();
    let s = env.server("");
    let l = data(&s, "links", json!({"path": "B/Target.md"}));
    assert_eq!(l["incoming"][0]["from"], "A/Source.md");
    assert_eq!(l["outgoing"][0]["path"], "A/Source.md");
    let d = data(&s, "rename", json!({"path": "B/Target.md", "new_name": "Цель", "update_links": true}));
    assert_eq!(d["path"], "B/Цель.md");
    assert_eq!(env.read("A/Source.md"), "See [b](../B/Цель.md), [[Цель]] and [[Цель|alias]].\n");
    let d = data(&s, "move", json!({"path": "B/Цель.md", "to_folder": "A", "update_links": true}));
    assert_eq!(d["moved"][0]["path"], "A/Цель.md");
    assert_eq!(env.read("A/Source.md"), "See [b](Цель.md), [[Цель]] and [[Цель|alias]].\n");
    assert_eq!(env.read("A/Цель.md"), "Back to [s](Source.md)\n");
    env.journal.undo_turn(s.binding().turn.as_ref().unwrap()).unwrap();
    assert_eq!(env.files(), before);
}

#[test]
fn tags_and_frontmatter_tools() {
    let env = Env::with_files(&[("t.md", "---\ntags: [work]\n---\nBody #idea here\n"), ("u.md", "#idea too\n")]);
    let s = env.server("");
    let d = data(&s, "tags", json!({}));
    assert_eq!(d["tags"][0], json!({"tag": "idea", "notes": 2}));
    let page = data(&s,"tags",json!({"limit":1}));
    assert_eq!(page["next_offset"],1);
    let last = data(&s,"tags",json!({"limit":1,"offset":page["next_offset"]}));
    assert_eq!(last["tags"][0], json!({"tag":"work","notes":1}));
    assert!(last["next_offset"].is_null());
    assert_eq!(paths(&data(&s, "notes_with_tag", json!({"tag": "#IDEA"}))["notes"]), ["t.md", "u.md"]);
    data(&s, "add_tag", json!({"path": "t", "tag": "q4"}));
    assert_eq!(env.read("t.md"), "---\ntags: [work, q4]\n---\nBody #idea here\n");
    data(&s, "remove_tag", json!({"path": "t", "tag": "idea"}));
    assert_eq!(env.read("t.md"), "---\ntags: [work, q4]\n---\nBody here\n");
    data(&s, "set_frontmatter", json!({"path": "t", "patch": {"tags": null, "status": "done"}}));
    assert_eq!(env.read("t.md"), "---\nstatus: done\n---\nBody here\n");
    assert_eq!(data(&s, "frontmatter", json!({"path": "t"}))["frontmatter"], json!({"status": "done"}));
}

#[test]
fn writes_disabled_and_repeat_cache() {
    let env = Env::with_files(&[("a.md", "x\n")]);
    let mut b = env.binding("");
    b.permissions = sage_tools::Permissions::InApp { writes: false };
    let s = sage_tools::InternalServer::new(sage_tools::ToolRegistry::standard(), b);
    assert!(matches!(err(&s, "append", json!({"path": "a.md", "content": "y"})), ToolError::WritesDisabled));
    assert!(s.definitions(&sage_tools::ToolFilter::all()).iter().all(|d| d["annotations"]["readOnlyHint"] == true));
    let s = env.server("");
    let first = call(&s, "read", json!({"path": "a.md"}));
    let again = call(&s, "read", json!({"path": "a.md"}));
    assert!(!first.cached && again.cached);
    assert!(again.result["content"][0]["text"].as_str().unwrap().contains("Same call"));
    data(&s, "append", json!({"path": "a.md", "content": "y"}));
    let after = call(&s, "read", json!({"path": "a.md"}));
    assert!(!after.cached, "a write invalidates cached reads");
    // A repeated write is not applied twice.
    let rep = call(&s, "append", json!({"path": "a.md", "content": "y"}));
    assert!(rep.cached && rep.outcome.change().is_none());
    assert_eq!(env.read("a.md"), "x\n\ny\n");
}

#[test]
fn mcp_shapes_and_json_rpc_errors() {
    let env = Env::with_files(&[("a.md", "x\n")]);
    let d = env.server("").dispatcher();
    let list = d.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})).unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 23);
    for t in tools {
        validate_mcp_tool(t);
    }
    let r = d.handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "list", "arguments": {}}})).unwrap();
    let res = &r["result"];
    assert_eq!(res["content"][0]["type"], "text");
    assert!(res["content"][0]["text"].is_string());
    assert!(res["structuredContent"].is_object());
    assert_eq!(res["isError"], false);
    assert!(res["_meta"]["sage/chip"].is_object());
    let r = d.handle(&json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "nope", "arguments": {}}})).unwrap();
    assert_eq!(r["error"]["code"], -32602);
    let r = d.handle(&json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "list", "arguments": "x"}})).unwrap();
    assert_eq!(r["error"]["code"], -32602);
    // Bad argument values → a tool result with isError (the model can fix the call).
    let r = d.handle(&json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "read", "arguments": {"colour": 1}}})).unwrap();
    assert_eq!(r["result"]["isError"], true);
    assert_eq!(r["result"]["structuredContent"]["error"], "invalid_args");
    let r = d.handle(&json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "read", "arguments": {"path": "zzz"}}})).unwrap();
    assert_eq!(r["result"]["structuredContent"]["error"], "not_found");
}

/// MCP `Tool` definition (schema 2025-06-18+/2026-07-28): name, inputSchema object, optional
/// title/description/annotations with boolean hints.
fn validate_mcp_tool(t: &Value) {
    let name = t["name"].as_str().expect("name");
    assert!(!name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'), "{name}");
    assert!(t["title"].is_string() && t["description"].is_string(), "{name}");
    let s = &t["inputSchema"];
    assert_eq!(s["type"], "object", "{name}");
    assert!(s["properties"].is_object(), "{name}");
    for r in s["required"].as_array().unwrap() {
        assert!(s["properties"].get(r.as_str().unwrap()).is_some(), "{name}.{r}");
    }
    for (k, p) in s["properties"].as_object().unwrap() {
        let ty = p["type"].as_str().unwrap_or_else(|| panic!("{name}.{k} type"));
        assert!(["object", "string", "integer", "boolean", "array"].contains(&ty), "{name}.{k}");
        if ty == "array" {
            assert!(p["items"].is_object(), "{name}.{k} items");
        }
    }
    for (k, v) in t["annotations"].as_object().unwrap() {
        if k.ends_with("Hint") {
            assert!(v.is_boolean(), "{name}.{k}");
        }
    }
}

#[test]
fn workspace_block_budgets_with_markers() {
    let env = Env::replica();
    for cwd in ["", "Work/W/Meetings", "Work/W", "Lessons"] {
        let s = env.server(cwd);
        let small = s.workspace_block(sage_tools::SMALL_BUDGET);
        let cloud = s.workspace_block(sage_tools::CLOUD_BUDGET);
        assert!(estimate_tokens(&small) <= sage_tools::SMALL_BUDGET, "{cwd}: {}", estimate_tokens(&small));
        assert!(estimate_tokens(&cloud) <= sage_tools::CLOUD_BUDGET, "{cwd}: {}", estimate_tokens(&cloud));
        assert!(small.contains(&format!("cwd (current folder; tools without a path act here): {}", if cwd.is_empty() { "/" } else { cwd })));
        assert!(small.contains("now: 2026-12-12 10:00"));
    }
    let s = env.server("Work/W/Meetings");
    let small = s.workspace_block(sage_tools::SMALL_BUDGET);
    assert!(small.contains("… ") && small.contains("more (use list"), "{small}");
    assert!(small.contains("📁 Work/W/Meetings/11.12.2026/ (5 notes)") || small.contains("📁 Work/W/Meetings/01.09.2026/"), "{small}");
}

#[test]
fn every_replica_note_is_readable_by_its_path() {
    let env = Env::replica();
    let s = env.server("");
    let snap = env.vault.snapshot();
    let notes: Vec<String> = snap.notes_under(snap.root).map(|n| n.path.to_string()).collect();
    assert_eq!(notes.len(), manifest()["notes"].as_u64().unwrap() as usize);
    for p in &notes {
        let d = data(&s, "read", json!({"path": p, "limit_lines": 1}));
        assert_eq!(d["path"], p.as_str());
    }
}

#[test]
fn git_tools_on_a_repository() {
    let env = Env::with_files(&[("n.md", "v1\n")]);
    let git = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .args(["-c", "user.name=Test", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&env.root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(st.status.success(), "{}", String::from_utf8_lossy(&st.stderr));
    };
    git(&["init", "-q"]);
    git(&["add", "n.md"]);
    git(&["commit", "-q", "-m", "first"]);
    std::fs::write(env.root.join("n.md"), "v2\n").unwrap();
    git(&["commit", "-q", "-am", "second"]);
    std::fs::write(env.root.join("n.md"), "v3\n").unwrap();
    env.vault.refresh();
    let s = env.server("");
    let log = data(&s, "git_log", json!({"path": "n.md"}));
    assert_eq!(log["commits"].as_array().unwrap().len(), 2);
    assert_eq!(log["commits"][0]["subject"], "second");
    let first = log["commits"][1]["hash"].as_str().unwrap().to_string();
    assert_eq!(data(&s, "git_show", json!({"path": "n.md", "rev": first}))["content"], "v1");
    let diff = data(&s, "git_diff", json!({"path": "n.md"}));
    assert!(diff["diff"].as_str().unwrap().contains("+v3"));
}
