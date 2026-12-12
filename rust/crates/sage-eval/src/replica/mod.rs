//! Structural replica of the owner's vault: the anonymised `Shape` (same folders, depths, counts, date-named notes,
//! recurring names in sibling folders) filled with **synthetic** ru/en text, frontmatter, tags, wikilinks, relative
//! links, long notes (> 10k chars), topic notes for date-scoped searches, hidden dirs and a non-markdown file.
//! Fully deterministic: same shape → byte-identical files, mtimes and git history.

pub mod text;

use crate::shape::{Shape, PEOPLE};
use crate::util::{fnv1a, join, leaf, note_date, parent, Rng};
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, TimeZone};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use text::{headings, long_body, paragraph, sentence, task, Lang};
use unicode_normalization::UnicodeNormalization;

/// The fixed "now" of every scenario and of the replica's mtimes/history (Europe/Moscow).
pub const NOW: &str = "2026-12-12T10:00:00+03:00";

pub fn now() -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(NOW).expect("valid NOW")
}

fn tz() -> FixedOffset {
    FixedOffset::east_opt(3 * 3600).expect("+03:00")
}

pub fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Committed anonymised shape of the owner's vault.
pub fn default_shape_path() -> PathBuf {
    crate_dir().join("shape/owner-shape.json")
}

/// Committed replica (`rust/tests/fixtures/vaults/structural-replica`).
pub fn fixture_dir() -> PathBuf {
    crate_dir().join("../../tests/fixtures/vaults/structural-replica")
}

/// Facts about the replica for test authors (written next to the fixture, outside the vault).
pub fn manifest_path() -> PathBuf {
    crate_dir().join("../../tests/fixtures/vaults/structural-replica.manifest.json")
}

/// Topic keyword planted in W meetings (mostly November) — «найди заметки про Атлас за ноябрь».
pub const TOPIC_RU: &str = "Атлас";
/// Topic keyword planted in English U meetings (mostly August).
pub const TOPIC_EN: &str = "Orion";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Calendar,
    Digest,
    Inbox,
    Meeting,
    OneOnOne,
    Lesson,
    Long,
    Note,
}

#[derive(Clone, Debug)]
pub struct GenNote {
    pub path: String,
    pub kind: Kind,
    pub lang: Lang,
    /// Date from the file name or a `DD.MM.YYYY` parent folder.
    pub name_date: Option<NaiveDate>,
    /// `date:` in frontmatter (equals `name_date` when both exist).
    pub fm_date: Option<NaiveDate>,
    pub mtime: DateTime<FixedOffset>,
    pub text: String,
    /// Earlier committed version (git history) and its commit time.
    pub early: Option<(DateTime<FixedOffset>, String)>,
}

#[derive(Clone, Debug)]
pub struct Replica {
    /// Every folder incl. root "" (from the shape).
    pub folders: Vec<String>,
    pub notes: Vec<GenNote>,
    /// Hidden files and non-markdown files: (rel path, bytes).
    pub extras: Vec<(String, Vec<u8>)>,
}

struct Plan {
    long: BTreeMap<String, (Lang, usize)>,
    atlas: BTreeSet<String>,
    orion: BTreeSet<String>,
    people: Vec<String>,
    one_on_one_stems: Vec<String>,
    /// (org, date) → meeting note stems.
    meetings: BTreeMap<(String, NaiveDate), Vec<String>>,
    calendars: BTreeSet<(String, NaiveDate)>,
}

fn org_area(path: &str) -> Option<(&str, &str)> {
    let mut it = path.split('/');
    (it.next()? == "Work").then_some(())?;
    let org = it.next()?;
    let area = it.next()?;
    it.next()?; // at least one more segment (the note or a subfolder)
    Some((org, area))
}

fn classify(path: &str) -> Kind {
    if let Some((_, area)) = org_area(path) {
        return match area {
            "Calendar" => Kind::Calendar,
            "Digests" => Kind::Digest,
            "Inbox" => Kind::Inbox,
            "Meetings" => Kind::Meeting,
            "1x1" => Kind::OneOnOne,
            _ => Kind::Note,
        };
    }
    if path.starts_with("Lessons/") { Kind::Lesson } else { Kind::Note }
}

fn stem(path: &str) -> &str {
    let l = leaf(path);
    l.strip_suffix(".md").unwrap_or(l)
}

fn first_in(paths: &[String], dir: &str, pred: impl Fn(&str) -> bool) -> Option<String> {
    paths.iter().find(|p| parent(p) == dir && pred(p)).cloned()
}

fn plan(shape: &Shape, paths: &[String]) -> Plan {
    let mut long = BTreeMap::new();
    if let Some(p) = first_in(paths, "Work/W/Technostream", |_| true) {
        long.insert(p, (Lang::Ru, 24_000));
    }
    if let Some(p) = first_in(paths, "Helpers", |_| true) {
        long.insert(p, (Lang::En, 12_500));
    }
    if let Some(p) = first_in(paths, "Work/U", |_| true) {
        long.insert(p, (Lang::Ru, 16_000));
    }
    let nov = |p: &str| note_date(p).is_some_and(|d| d.year() == 2026 && d.month() == 11);
    // A long meeting note in a November day folder with a name that exists nowhere else (unambiguous target).
    let mut leaf_count: BTreeMap<&str, usize> = BTreeMap::new();
    for p in paths {
        *leaf_count.entry(leaf(p)).or_insert(0) += 1;
    }
    let long_meeting = paths.iter().find(|p| {
        p.starts_with("Work/W/Meetings/") && parent(p) != "Work/W/Meetings" && nov(p) && leaf_count[leaf(p)] == 1
    });
    if let Some(p) = long_meeting {
        long.insert(p.clone(), (Lang::Ru, 11_000));
    }

    let w_meeting = |p: &str| p.starts_with("Work/W/Meetings/");
    let month_is = |p: &str, m: u32| note_date(p).is_some_and(|d| d.year() == 2026 && d.month() == m);
    let pick = |pred: &dyn Fn(&str) -> bool, modulo: u64, min: usize| -> Vec<String> {
        let cands: Vec<&String> = paths.iter().filter(|p| pred(p)).collect();
        let mut chosen: Vec<String> =
            cands.iter().filter(|p| fnv1a(p.as_bytes()).is_multiple_of(modulo)).map(|p| p.to_string()).collect();
        for c in &cands {
            if chosen.len() >= min {
                break;
            }
            if !chosen.contains(c) {
                chosen.push(c.to_string());
            }
        }
        chosen
    };
    let mut atlas: BTreeSet<String> = BTreeSet::new();
    atlas.extend(pick(&|p| w_meeting(p) && month_is(p, 11), 5, 4));
    atlas.extend(pick(&|p| w_meeting(p) && month_is(p, 10), 11, 1));
    atlas.extend(pick(&|p| w_meeting(p) && month_is(p, 12), 11, 1));
    atlas.extend(pick(&|p| p.starts_with("Work/W/Inbox/") && month_is(p, 11), 1_000_000, 1));
    let en = |p: &str| Lang::of_title(stem(p)) == Lang::En;
    let mut orion: BTreeSet<String> = BTreeSet::new();
    orion.extend(pick(&|p| p.starts_with("Work/U/Meetings/") && en(p) && month_is(p, 8), 3, 3));
    orion.extend(pick(&|p| p.starts_with("Work/U/Meetings/") && en(p) && month_is(p, 7), 7, 1));

    let mut people: Vec<String> = shape
        .folders
        .iter()
        .filter(|f| parent(&f.path).ends_with("/1x1"))
        .map(|f| leaf(&f.path).to_string())
        .collect();
    for p in PEOPLE {
        if !people.iter().any(|x| x == p) {
            people.push((*p).to_string());
        }
    }
    let one_on_one_stems = paths
        .iter()
        .filter(|p| classify(p) == Kind::OneOnOne)
        .map(|p| stem(p).nfc().collect::<String>())
        .collect();
    let mut meetings: BTreeMap<(String, NaiveDate), Vec<String>> = BTreeMap::new();
    let mut calendars = BTreeSet::new();
    for p in paths {
        if let (Some((org, area)), Some(d)) = (org_area(p), note_date(p)) {
            match area {
                "Meetings" => meetings.entry((org.to_string(), d)).or_default().push(stem(p).nfc().collect()),
                "Calendar" => {
                    calendars.insert((org.to_string(), d));
                }
                _ => {}
            }
        }
    }
    Plan { long, atlas, orion, people, one_on_one_stems, meetings, calendars }
}

fn fm(fields: &[(&str, String)]) -> String {
    let mut s = String::from("---\n");
    for (k, v) in fields {
        s.push_str(&format!("{k}: {v}\n"));
    }
    s.push_str("---\n\n");
    s
}

fn list(items: &[String]) -> String {
    format!("[{}]", items.join(", "))
}

fn dot_date(d: NaiveDate) -> String {
    d.format("%d.%m.%Y").to_string()
}

fn mtime_for(path: &str, date: Option<NaiveDate>) -> DateTime<FixedOffset> {
    let h = fnv1a(path.as_bytes());
    let day = date.unwrap_or_else(|| {
        NaiveDate::from_ymd_opt(2026, 7, 1).expect("date") + Duration::days((h % 160) as i64)
    });
    let t = tz()
        .from_local_datetime(&day.and_hms_opt(18, 0, 0).expect("time"))
        .single()
        .expect("fixed offset")
        + Duration::minutes(((h >> 8) % 180) as i64);
    let cap = now() - Duration::hours(12) - Duration::minutes(((h >> 16) % 300) as i64);
    t.min(cap)
}

fn people_for(rng: &mut Rng, plan: &Plan, n: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    while out.len() < n {
        let p = rng.pick(&plan.people).clone();
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// Relative markdown link from the note's folder to `Work/<org>/Calendar/<DD.MM.YYYY>.md`.
fn calendar_link(path: &str, org: &str, d: NaiveDate) -> String {
    let base = format!("Work/{org}");
    let below = parent(path).strip_prefix(&base).unwrap_or("").trim_start_matches('/');
    let ups = below.split('/').filter(|s| !s.is_empty()).count();
    format!("{}Calendar/{}.md", "../".repeat(ups), dot_date(d))
}

fn gen_note(path: &str, plan: &Plan) -> GenNote {
    let mut rng = Rng::seeded(path);
    let title: String = stem(path).nfc().collect();
    let name_date = note_date(path);
    let mut kind = classify(path);
    let mut lang = Lang::of_title(&title);
    let long = plan.long.get(path).copied();
    let org = org_area(path).map(|(o, _)| o.to_string());
    let atlas = plan.atlas.contains(path);
    let orion = plan.orion.contains(path);
    let h = headings(lang);
    let mut fm_date = name_date;
    let mut early = None;
    let mut mtime = mtime_for(path, name_date);

    let text = match kind {
        Kind::Calendar => {
            let d = name_date.expect("calendar notes are date-named");
            let mut body = fm(&[("date", d.to_string()), ("tags", list(&["calendar".into()]))]);
            body.push_str(&format!("# {}\n\n", dot_date(d)));
            let meetings = org.as_ref().and_then(|o| plan.meetings.get(&(o.clone(), d)));
            let mut hour = 9 + rng.below(2);
            if let Some(ms) = meetings {
                for m in ms {
                    body.push_str(&format!("- {hour:02}:{:02} — [[{m}]]\n", 30 * rng.below(2)));
                    hour += 1;
                }
            }
            for _ in 0..rng.range(1, 3) {
                body.push_str(&format!("- {hour:02}:00 — {}\n", task(&mut rng, lang)));
                hour += 1;
            }
            body
        }
        Kind::Digest => {
            let d = name_date.expect("digests are date-named");
            let mut body = fm(&[("date", d.to_string()), ("tags", list(&["digest".into()]))]);
            let (t, main, meet) = match lang {
                Lang::Ru => ("Дайджест за", "Главное", "Встречи"),
                Lang::En => ("Digest for", "Highlights", "Meetings"),
            };
            body.push_str(&format!("# {t} {}\n\n## {main}\n\n", dot_date(d)));
            for _ in 0..rng.range(2, 4) {
                body.push_str(&format!("- {}\n", sentence(&mut rng, lang)));
            }
            if let Some(ms) = org.as_ref().and_then(|o| plan.meetings.get(&(o.clone(), d))) {
                body.push_str(&format!("\n## {meet}\n\n"));
                for m in ms.iter().take(4) {
                    body.push_str(&format!("- [[{m}]] — {}\n", sentence(&mut rng, lang)));
                }
            }
            body.push_str(&format!("\n[[{}]]\n", dot_date(d)));
            body
        }
        Kind::Inbox => {
            let d = name_date.expect("inbox notes are date-named");
            let t = if lang == Lang::Ru { "Входящие" } else { "Inbox" };
            let mut body = format!("# {t} {}\n\n", dot_date(d));
            for i in 0..rng.range(3, 7) {
                let done = if rng.chance(1, 3) { "x" } else { " " };
                let tag = match (lang, i % 3) {
                    (Lang::Ru, 0) => " #задачи",
                    (Lang::Ru, 1) => " #идеи",
                    (Lang::En, 0) => " #todo",
                    (Lang::En, 1) => " #ideas",
                    _ => "",
                };
                body.push_str(&format!("- [{done}] {}{tag}\n", task(&mut rng, lang)));
            }
            if atlas {
                body.push_str(&format!("- [ ] Собрать вопросы по проекту {TOPIC_RU} к синку #atlas\n"));
            }
            body
        }
        Kind::Meeting => {
            let n_people = rng.range(2, 4);
            let parts = people_for(&mut rng, plan, n_people);
            let mut tags = vec!["meeting".to_string()];
            if atlas {
                tags.push("atlas".into());
            }
            if orion {
                tags.push("orion".into());
            }
            let mut fields = Vec::new();
            if let Some(d) = name_date {
                fields.push(("date", d.to_string()));
            }
            fields.push(("type", "meeting".to_string()));
            fields.push(("participants", list(&parts)));
            fields.push(("tags", list(&tags)));
            let mut body = fm(&fields);
            body.push_str(&format!("# {title}\n\n## {}\n\n", h.agenda));
            for _ in 0..rng.range(2, 4) {
                body.push_str(&format!("- {}\n", task(&mut rng, lang)));
            }
            body.push_str(&format!("\n## {}\n\n{}\n\n", h.discussion, paragraph(&mut rng, lang, 2, 4)));
            if atlas {
                body.push_str(&format!(
                    "Отдельно обсудили проект {TOPIC_RU}: {}\n\n",
                    sentence(&mut rng, Lang::Ru).to_lowercase()
                ));
            }
            if orion {
                body.push_str(&format!(
                    "We also covered the {TOPIC_EN} rollout: {}\n\n",
                    sentence(&mut rng, Lang::En).to_lowercase()
                ));
            }
            if let Some((_, n)) = long {
                kind = Kind::Long;
                body.push_str(&long_body(&mut rng, lang, n));
            }
            body.push_str(&format!("## {}\n\n", h.decisions));
            for _ in 0..rng.range(1, 3) {
                body.push_str(&format!("- {}\n", sentence(&mut rng, lang)));
            }
            body.push_str(&format!("\n## {}\n\n", h.actions));
            for _ in 0..rng.range(1, 3) {
                let who = if plan.one_on_one_stems.is_empty() || rng.chance(1, 2) {
                    rng.pick(&parts).clone()
                } else {
                    format!("[[{}]]", rng.pick(&plan.one_on_one_stems))
                };
                body.push_str(&format!("- [ ] {} — {who}\n", task(&mut rng, lang)));
            }
            body.push_str(&format!("\n{}: {}\n", h.participants, parts.join(", ")));
            if let (Some(o), Some(d)) = (&org, name_date)
                && plan.calendars.contains(&(o.clone(), d)) {
                    body.push_str(&format!("\n{}: [{}]({})\n", h.see_also, h.calendar, calendar_link(path, o, d)));
                }
            body
        }
        Kind::OneOnOne => {
            let person = leaf(parent(path)).to_string();
            let mut fields = Vec::new();
            if let Some(d) = name_date {
                fields.push(("date", d.to_string()));
            }
            fields.push(("type", "one-on-one".to_string()));
            fields.push(("person", person.clone()));
            fields.push(("tags", list(&["1x1".into()])));
            let mut body = fm(&fields);
            body.push_str(&format!("# {title}\n\n## Как дела\n\n{}\n\n", paragraph(&mut rng, Lang::Ru, 2, 3)));
            body.push_str(&format!("## Рост\n\n{}\n\n## Договорённости\n\n", paragraph(&mut rng, Lang::Ru, 1, 3)));
            for _ in 0..rng.range(1, 3) {
                body.push_str(&format!("- [ ] {}\n", task(&mut rng, Lang::Ru)));
            }
            lang = Lang::Ru;
            body
        }
        Kind::Lesson | Kind::Note | Kind::Long => {
            if kind == Kind::Lesson && fm_date.is_none() {
                fm_date = NaiveDate::from_ymd_opt(2026, 11, 10 + (fnv1a(path.as_bytes()) % 15) as u32);
                mtime = mtime_for(path, fm_date);
            }
            let mut fields = Vec::new();
            if let Some(d) = fm_date {
                fields.push(("date", d.to_string()));
            }
            let mut tags: Vec<String> = Vec::new();
            if kind == Kind::Lesson {
                tags.extend(["lessons".to_string(), "teamlead".to_string()]);
            }
            if let Some((l, n)) = long {
                kind = Kind::Long;
                lang = l;
                tags.push("longread".into());
                let body_full = long_body(&mut rng, l, n);
                // History: a first draft with ~55 % of the paragraphs, committed months earlier.
                let cut = body_full
                    .match_indices("\n\n**")
                    .map(|(i, _)| i + 2)
                    .find(|i| *i * 100 >= body_full.len() * 55)
                    .unwrap_or(body_full.len());
                let head = format!("# {title}\n\n");
                fields.push(("tags", list(&tags)));
                let front = fm(&fields);
                let draft = format!("{front}{head}{}", &body_full[..cut]);
                mtime = tz().with_ymd_and_hms(2026, 11, 20, 19, 0, 0).single().expect("time")
                    + Duration::minutes((fnv1a(path.as_bytes()) % 50) as i64);
                early = Some((tz().with_ymd_and_hms(2026, 8, 14, 12, 0, 0).single().expect("time"), draft));
                format!("{front}{head}{body_full}")
            } else {
                if !tags.is_empty() {
                    fields.push(("tags", list(&tags)));
                }
                let mut body = if fields.is_empty() { String::new() } else { fm(&fields) };
                body.push_str(&format!("# {title}\n\n"));
                for _ in 0..rng.range(2, 4) {
                    body.push_str(&paragraph(&mut rng, lang, 2, 4));
                    body.push_str("\n\n");
                }
                if rng.chance(1, 2) {
                    for _ in 0..rng.range(2, 4) {
                        body.push_str(&format!("- {}\n", task(&mut rng, lang)));
                    }
                }
                body
            }
        }
    };
    GenNote { path: path.to_string(), kind, lang, name_date, fm_date, mtime, text, early }
}

const SYNTHETIC_BINARY: &[u8] = b"SAGE-EVAL SYNTHETIC BINARY - not a real file\n";

/// Builds the replica in memory.
pub fn build(shape: &Shape) -> Replica {
    let paths: Vec<String> = shape.note_paths().collect();
    let plan = plan(shape, &paths);
    let notes = paths.iter().map(|p| gen_note(p, &plan)).collect();
    let mut extras: Vec<(String, Vec<u8>)> = vec![
        (".gitignore".into(), b".obsidian/workspace.json\n.DS_Store\n".to_vec()),
        (".obsidian/app.json".into(), b"{\n  \"alwaysUpdateLinks\": true\n}\n".to_vec()),
        (".obsidian/workspace.json".into(), b"{\n  \"main\": {}\n}\n".to_vec()),
        (".claude/settings.json".into(), b"{}\n".to_vec()),
    ];
    let host = shape.folders.iter().find(|f| f.path == "Helpers").map_or("", |f| f.path.as_str());
    for (ext, n) in &shape.other_files {
        for i in 1..=*n {
            let name = if ext.is_empty() { format!("attachment-{i}") } else { format!("attachment-{i}.{ext}") };
            extras.push((join(host, &name), SYNTHETIC_BINARY.to_vec()));
        }
    }
    Replica { folders: shape.folders.iter().map(|f| f.path.clone()).collect(), notes, extras }
}

#[derive(Clone, Copy, Debug)]
pub struct WriteOpts {
    pub mtimes: bool,
    pub git: bool,
}

fn write_file(root: &Path, rel: &str, bytes: &[u8]) -> io::Result<()> {
    let p = root.join(rel);
    if let Some(d) = p.parent() {
        fs::create_dir_all(d)?;
    }
    fs::write(p, bytes)
}

fn git(dest: &Path, args: &[&str], when: Option<DateTime<FixedOffset>>) -> io::Result<()> {
    let mut cmd = Command::new("git");
    cmd.current_dir(dest)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c", "user.name=Sage Eval", "-c", "user.email=eval@sage.invalid", "-c", "commit.gpgsign=false",
            "-c", "core.autocrlf=false", "-c", "core.precomposeunicode=false", "-c", "init.defaultBranch=main",
        ])
        .args(args);
    if let Some(t) = when {
        let s = t.to_rfc3339();
        cmd.env("GIT_AUTHOR_DATE", &s).env("GIT_COMMITTER_DATE", &s);
    }
    let out = cmd.output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr).trim())))
    }
}

/// Writes the replica into `dest` (created; must be empty or absent). With `git`, the history is replayed month by
/// month (a commit per month of note mtimes, long-note drafts first), ending in exactly the final tree.
pub fn write(r: &Replica, dest: &Path, opts: WriteOpts) -> io::Result<()> {
    if dest.exists() && fs::read_dir(dest)?.next().is_some() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} is not empty", dest.display())));
    }
    fs::create_dir_all(dest)?;
    for f in &r.folders {
        fs::create_dir_all(dest.join(f))?;
    }
    if opts.git {
        git(dest, &["init", "-q"], None)?;
        // (commit time, rel path, content); drafts and finals are separate events.
        let mut events: Vec<(DateTime<FixedOffset>, &str, &str)> = Vec::new();
        for n in &r.notes {
            if let Some((t, draft)) = &n.early {
                events.push((*t, &n.path, draft));
            }
            events.push((n.mtime, &n.path, &n.text));
        }
        events.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(b.1)));
        let first = events.first().map(|e| e.0).unwrap_or_else(now);
        for (rel, bytes) in &r.extras {
            write_file(dest, rel, bytes)?;
        }
        let mut month = (first.year(), first.month());
        let mut last = first;
        let mut first_commit = true;
        let commit = |month: (i32, u32), at: DateTime<FixedOffset>, initial: bool| -> io::Result<()> {
            git(dest, &["add", "-A"], None)?;
            let msg = if initial {
                format!("Импорт заметок {:04}-{:02}", month.0, month.1)
            } else {
                format!("Заметки за {:04}-{:02}", month.0, month.1)
            };
            git(dest, &["commit", "-q", "--allow-empty", "-m", &msg], Some(at))
        };
        for (t, rel, content) in &events {
            if (t.year(), t.month()) != month {
                commit(month, last, first_commit)?;
                first_commit = false;
                month = (t.year(), t.month());
            }
            write_file(dest, rel, content.as_bytes())?;
            last = *t;
        }
        commit(month, last, first_commit)?;
    } else {
        for (rel, bytes) in &r.extras {
            write_file(dest, rel, bytes)?;
        }
        for n in &r.notes {
            write_file(dest, &n.path, n.text.as_bytes())?;
        }
    }
    if opts.mtimes {
        let mut newest: BTreeMap<&str, DateTime<FixedOffset>> = BTreeMap::new();
        for n in &r.notes {
            let f = fs::File::options().write(true).open(dest.join(&n.path))?;
            f.set_modified(n.mtime.into())?;
            let mut d = parent(&n.path);
            loop {
                let e = newest.entry(d).or_insert(n.mtime);
                *e = (*e).max(n.mtime);
                if d.is_empty() {
                    break;
                }
                d = parent(d);
            }
        }
        // Folder mtime = newest note below it (what a real vault looks like after edits), deepest first.
        for (d, t) in newest.iter().rev() {
            fs::File::open(dest.join(d))?.set_modified((*t).into())?;
        }
    }
    Ok(())
}

/// Fresh replica with mtimes and git history in `dest` (eval runs, tool goldens that need git/mtime).
pub fn materialize(dest: &Path) -> io::Result<Replica> {
    let shape = Shape::load(&default_shape_path())?;
    let r = build(&shape);
    write(&r, dest, WriteOpts { mtimes: true, git: true })?;
    Ok(r)
}

/// Compares a written replica (e.g. the committed fixture) with the generator output. Names compared NFC.
pub fn verify(r: &Replica, dir: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    let expected: BTreeMap<String, &[u8]> = r
        .notes
        .iter()
        .map(|n| (n.path.nfc().collect::<String>(), n.text.as_bytes()))
        .chain(r.extras.iter().map(|(p, b)| (p.nfc().collect::<String>(), b.as_slice())))
        .collect();
    let mut found = BTreeSet::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let Ok(rd) = fs::read_dir(dir.join(&rel)) else {
            problems.push(format!("unreadable dir {}", rel.display()));
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if rel.as_os_str().is_empty() && name == ".git" {
                continue;
            }
            let child = rel.join(&name);
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(child);
            } else {
                let key: String = child.to_string_lossy().nfc().collect();
                match expected.get(&key) {
                    None => problems.push(format!("unexpected file {key}")),
                    Some(want) => {
                        if fs::read(e.path()).ok().as_deref() != Some(*want) {
                            problems.push(format!("content differs: {key}"));
                        }
                    }
                }
                found.insert(key);
            }
        }
    }
    for k in expected.keys() {
        if !found.contains(k) {
            problems.push(format!("missing file {k}"));
        }
    }
    problems
}

#[derive(Serialize)]
pub struct Manifest {
    pub now: &'static str,
    pub notes: usize,
    pub folders: usize,
    pub folders_by_depth: BTreeMap<u32, u32>,
    pub meeting_folders: Vec<&'static str>,
    pub yesterday_folder: String,
    pub yesterday_notes: Vec<String>,
    pub long_notes: Vec<LongNote>,
    pub duplicate_names: Vec<DuplicateName>,
    pub topic_ru: TopicFacts,
    pub topic_en: TopicFacts,
    pub nfd_names: usize,
    pub frontmatter_only_dates: Vec<String>,
    pub hidden: Vec<String>,
    pub non_markdown: Vec<String>,
}

#[derive(Serialize)]
pub struct LongNote {
    pub path: String,
    pub chars: usize,
    pub lang: &'static str,
}

#[derive(Serialize)]
pub struct DuplicateName {
    pub name: String,
    pub count: usize,
    pub examples: Vec<String>,
}

#[derive(Serialize)]
pub struct TopicFacts {
    pub keyword: &'static str,
    pub notes_by_month: BTreeMap<String, Vec<String>>,
}

pub fn manifest(r: &Replica, shape: &Shape) -> Manifest {
    let yesterday = (now() - Duration::days(1)).date_naive();
    let yfolder = format!("Work/W/Meetings/{}", dot_date(yesterday));
    let mut by_name: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for n in &r.notes {
        if !n.path.contains("/Calendar/") && !n.path.contains("/Digests/") && !n.path.contains("/Inbox/") {
            by_name.entry(leaf(&n.path).nfc().collect()).or_default().push(n.path.nfc().collect());
        }
    }
    let mut dups: Vec<DuplicateName> = by_name
        .into_iter()
        .filter(|(_, v)| v.len() > 1)
        .map(|(name, v)| DuplicateName { name, count: v.len(), examples: v.into_iter().take(3).collect() })
        .collect();
    dups.sort_by(|a, b| b.count.cmp(&a.count).then(a.name.cmp(&b.name)));
    dups.truncate(8);
    let topic = |kw: &'static str| {
        let mut m: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for n in r.notes.iter().filter(|n| n.text.contains(kw)) {
            let d = n.name_date.or(n.fm_date).map_or("undated".to_string(), |d| d.format("%Y-%m").to_string());
            m.entry(d).or_default().push(n.path.nfc().collect());
        }
        TopicFacts { keyword: kw, notes_by_month: m }
    };
    Manifest {
        now: NOW,
        notes: r.notes.len(),
        folders: r.folders.len(),
        folders_by_depth: shape.source.folders_by_depth.clone(),
        meeting_folders: vec!["Work/U/Meetings", "Work/W/Meetings"],
        yesterday_notes: r
            .notes
            .iter()
            .filter(|n| parent(&n.path) == yfolder)
            .map(|n| n.path.nfc().collect())
            .collect(),
        yesterday_folder: yfolder,
        long_notes: r
            .notes
            .iter()
            .filter(|n| n.kind == Kind::Long)
            .map(|n| LongNote {
                path: n.path.nfc().collect(),
                chars: n.text.chars().count(),
                lang: if n.lang == Lang::Ru { "ru" } else { "en" },
            })
            .collect(),
        duplicate_names: dups,
        topic_ru: topic(TOPIC_RU),
        topic_en: topic(TOPIC_EN),
        nfd_names: r.notes.iter().filter(|n| n.path.nfc().collect::<String>() != n.path).count(),
        frontmatter_only_dates: r
            .notes
            .iter()
            .filter(|n| n.name_date.is_none() && n.fm_date.is_some())
            .map(|n| n.path.nfc().collect())
            .collect(),
        hidden: r.extras.iter().filter(|(p, _)| p.starts_with('.')).map(|(p, _)| p.clone()).collect(),
        non_markdown: r.extras.iter().filter(|(p, _)| !p.starts_with('.')).map(|(p, _)| p.clone()).collect(),
    }
}
