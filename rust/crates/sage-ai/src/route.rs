//! Deterministic routing for small local models (specs/02 R17/R18):
//! - [`intents`]: which tool families a message needs → per-step tool subsets (4–8 tools, not 20);
//! - [`prerun`]: obvious read intents («что в папке X», «прочитай X», «найди заметки про X за ноябрь»,
//!   «какие встречи были вчера в Meetings», «где я?») are executed by the runtime BEFORE the model call
//!   and injected as tool results, so the model only has to summarise.
//!
//! Patterns are deliberately conservative (high precision): anything unclear goes to the model.

use chrono::{Datelike, NaiveDate};
use sage_tools::Intent;
use serde_json::{Value, json};

pub(crate) mod conversation;

fn norm(text: &str) -> String {
    text.trim().to_lowercase().replace('ё', "е")
}

fn has_any(t: &str, words: &[&str]) -> bool {
    words.iter().any(|w| t.contains(w))
}

pub(crate) fn asks_for_summary(text: &str) -> bool {
    has_any(&norm(text), &["о чем ", "кратко", "перескажи", "суть заметки", "summarize", "summarise", "summary", "what is this note about"])
}

/// Navigation examples belong on navigation turns. On greetings and unrelated writing tasks
/// some small models answer the last example instead of the current user.
pub(crate) fn needs_examples(text: &str) -> bool {
    let t = norm(text);
    !has_any(&t, WRITE) && !has_any(&t, ORGANIZE) && !has_any(&t, DELETE)
        && (has_any(&t, &["папк", "директори", "folder", "directory", "what's in", "что в ", "встреч", "meeting"])
            || date_phrase(&t).is_some())
}

const WRITE: &[&str] = &[
    "создай", "создать", "сделай заметк", "напиши", "запиши", "добавь", "допиши", "дополни", "измени", "исправь",
    "отредактир", "замени", "поправь", "обнови", "вставь", "create", "write", "add ", "append", "edit", "change",
    "fix ", "replace", "update", "insert", "tag ", "тег",
];
const ORGANIZE: &[&str] = &["перенеси", "перемести", "переименуй", "move", "rename", "папку создай", "создай папку", "new folder"];
const DELETE: &[&str] = &["удали", "удалить", "сотри", "в корзину", "delete", "remove", "trash"];
const DATE: &[&str] = &[
    "вчера", "сегодня", "позавчера", "недел", "месяц", "за январ", "за феврал", "за март", "за апрел", "за ма", "за июн",
    "за июл", "за август", "за сентябр", "за октябр", "за ноябр", "за декабр", "в январ", "в феврал", "в марте", "в апрел",
    "в мае", "в июн", "в июл", "в август", "в сентябр", "в октябр", "в ноябр", "в декабр", "yesterday", "today", "week",
    "month", "january", "february", "march", "april", " may", "june", "july", "august", "september", "october",
    "november", "december", "когда", "when", "встреч", "meeting",
];
const SEARCH: &[&str] = &["найди", "поищи", "ищи", "поиск", "где у меня", "где я писал", "упомина", "find", "search", "look for", "mention", "про ", "about "];
const META: &[&str] = &["тег", "#", "ссылк", "ссылает", "backlink", "tag", "link", "frontmatter"];
const HISTORY: &[&str] = &[
    "истори", "коммит", "git", "history", "commit", "diff", "кто менял", "что менялось", "изменения в", "менял", "last changed",
    "last modified", "last edited", "last updated", "was changed", "was modified", "was edited",
];
/// «когда (последний раз) менялась …» / "when was … last changed": the answer is in the git history.
const CHANGED: &[&str] = &["менял", "изменен", "редактир", "changed", "modified", "edited", "updated"];
/// Changes inside an existing note (subset of [`WRITE`]; no creation).
const EDIT: &[&str] = &[
    "замени", "измени", "исправь", "поправь", "отредактир", "допиши", "дополни", "добавь", "вставь", "обнови", "change",
    "replace", "fix ", "edit", "append", "add ", "insert", "update",
];
/// A short confirmation («да», «да, удали», "yes", "go ahead") without a negation.
pub fn is_affirmative(text: &str) -> bool {
    let t = norm(text);
    let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let first = words.first().copied().unwrap_or_default();
    words.len() <= 4
        && (["да", "ага", "давай", "конечно", "подтверждаю", "ок", "ok", "okay", "yes", "yep", "sure"].contains(&first)
            || t.starts_with("go ahead")
            || t.starts_with("do it"))
        && !words.iter().any(|w| ["нет", "не", "no", "not", "dont", "don"].contains(w))
}

/// The open note named as the target.
const THIS_NOTE: &[&str] = &[
    "этой заметк", "эту заметк", "текущей заметк", "текущую заметк", "открытой заметк", "открытую заметк", "this note",
    "current note", "open note",
];

/// Tool families for `text`; short follow-ups («да», «а во второй?») inherit the previous user message's.
pub fn intents(text: &str, previous_user: Option<&str>) -> Vec<Intent> {
    let t = norm(text);
    let mut out = vec![Intent::Navigate, Intent::Read];
    let groups: [(&[&str], &[Intent]); 7] = [
        (WRITE, &[Intent::Write]),
        (ORGANIZE, &[Intent::Organize]),
        (DELETE, &[Intent::Delete, Intent::Search]),
        (DATE, &[Intent::Date]),
        (SEARCH, &[Intent::Search]),
        (META, &[Intent::Meta]),
        (HISTORY, &[Intent::History]),
    ];
    for (words, add) in groups {
        if has_any(&t, words) {
            add_all(&mut out, add);
        }
    }
    if !out.contains(&Intent::Date) && (day_range(&t, NaiveDate::default()).is_some() || single_day(&t, NaiveDate::default()).is_some()) {
        add_all(&mut out, &[Intent::Date]);
    }
    if t.split_whitespace().count() <= 4
        && let Some(prev) = previous_user
    {
        add_all(&mut out, &intents(prev, None));
    }
    if out.len() == 2 {
        // Open question: reading tools incl. search and dates.
        add_all(&mut out, &[Intent::Search, Intent::Date]);
    }
    out
}

fn add_all(out: &mut Vec<Intent>, add: &[Intent]) {
    for i in add {
        if !out.contains(i) {
            out.push(*i);
        }
    }
}

/// A read call the runtime runs before the model (name + arguments).
#[derive(Clone, Debug, PartialEq)]
pub struct Prerun {
    pub name: &'static str,
    pub args: Value,
}

/// A date explicitly qualified by "calendar" identifies the corresponding daily note,
/// not every note edited on that day. Resolve only an existing, unique calendar entry.
pub(crate) fn calendar(text: &str, ctx: &sage_tools::ToolCtx<'_>) -> Option<Prerun> {
    let t = norm(text);
    if !has_any(&t, &["в календаре ", "in calendar ", "on the calendar "])
        || has_any(&t, WRITE) || has_any(&t, ORGANIZE) || has_any(&t, DELETE) { return None; }
    let (day, span) = single_day(text, ctx.now.date_naive())?;
    let before = text[..span.start].trim_end();
    let parent = after_marker(before, &["в календаре ", "in calendar ", "on the calendar "])
        .and_then(|s| s.split_whitespace().next().map(str::to_string))
        .filter(|s| !matches!(s.as_str(), "на" | "за" | "on" | "for"));
    let base = match parent {
        None => ctx.cwd.clone(),
        Some(dir) => sage_tools::resolve_folder(ctx, &dir).ok()?,
    };
    let snap = ctx.vault.snapshot();
    let mut found = None;
    for folder in ["Calendar", "Календарь"] {
        let dir = if base.name().eq_ignore_ascii_case(folder) {base.clone()} else {base.join(folder).ok()?};
        for format in ["%d.%m.%Y", "%Y-%m-%d"] {
            let path = dir.join(&format!("{}.md", day.format(format))).ok()?;
            if snap.find(&path).is_some_and(|id| snap.node(id).is_note()) && found.replace(path).is_some() {
                return None;
            }
        }
    }
    Some(Prerun {name:"read", args:json!({"path":found?})})
}

/// Obvious read intents → calls. `today` = the turn's local date; `current_note` = the open note.
pub fn prerun(text: &str, today: NaiveDate, current_note: Option<&str>) -> Vec<Prerun> {
    let t = norm(text);
    let raw = text.trim();
    let bare = t.trim_end_matches(['?', '!', '.']).trim_end();
    if has_any(bare, &["дерево ", "структуру ", "tree ", "structure "]) && let Some(p) = tree_request(raw) {
        return vec![p];
    }
    if matches!(bare, "какие теги есть в хранилище" | "какие теги есть" | "покажи теги" | "what tags do i use" | "list tags" | "show my tags") {
        return vec![Prerun { name: "tags", args: json!({}) }];
    }
    if ["покажи заметки с тегом ", "какие заметки с тегом ", "show notes tagged ", "list notes tagged "].iter().any(|p| t.starts_with(p))
        && let Some(tag) = after_marker(raw, &["с тегом ", "tagged "])
        && !tag.contains(char::is_whitespace)
    {
        return vec![Prerun { name: "notes_with_tag", args: json!({"tag": tag}) }];
    }
    // «когда последний раз менялась заметка X.md?» / "when was «X» last changed?" → the note's git history (first:
    // "changed"/"updated" are edit/write words too). Only with a named note or the open one.
    for prefix in ["show the change history of ", "show the history of ", "show change history for ", "show git history for ",
                    "покажи историю изменений ", "покажи историю правок ", "история изменений "] {
        if t.starts_with(prefix) && let Some(arg) = raw.get(prefix.len()..) {
            let arg = arg.trim_end_matches(['?', '!']).trim();
            let arg = arg.strip_prefix("заметки ").or_else(|| arg.strip_prefix("the note ")).unwrap_or(arg);
            let path = crate::literal::unquote(arg);
            if !path.contains(['\n', ';', '?']) && (path.len() != arg.len() || path.to_lowercase().ends_with(".md")) {
                return vec![Prerun {name:"git_log",args:json!({"path":path,"limit":20})}];
            }
        }
    }
    if (t.starts_with("когда") || t.starts_with("when "))
        && has_any(&t, CHANGED)
        && !has_any(&t, ORGANIZE)
        && !has_any(&t, DELETE)
    {
        let named = quoted(raw).or_else(|| {
            after_marker(raw, &["заметка ", "заметку ", "заметки ", "файл ", "note ", "file "]).filter(|x| x.to_lowercase().ends_with(".md"))
        });
        let path = named.or_else(|| current_note.filter(|_| has_any(&t, THIS_NOTE)).map(str::to_string));
        if let Some(path) = path {
            return vec![Prerun { name: "git_log", args: json!({ "path": path, "limit": 5 }) }];
        }
    }
    // An edit of the OPEN note («в этой заметке замени …», "in this note, change …"): the runtime reads the note
    // first so the model can copy the exact `old` text (small models otherwise guess line offsets).
    if let Some(cur) = current_note
        && has_any(&t, EDIT)
        && has_any(&t, THIS_NOTE)
        && !has_any(&t, ORGANIZE)
        && !has_any(&t, DELETE)
    {
        return vec![Prerun { name: "read", args: json!({ "path": cur }) }];
    }
    // Explicit deletion targets always require confirmation. Ask about ambiguous names before the model can guess.
    if let Some(path) = delete_target(&t, raw, current_note) {
        return vec![Prerun { name: "delete", args: json!({ "paths": [path] }) }];
    }
    // Anything else that writes goes to the model (it needs to plan the change).
    if has_any(&t, WRITE) || has_any(&t, ORGANIZE) || has_any(&t, DELETE) {
        return Vec::new();
    }
    // «где я?» / «where am I?»
    if matches!(bare, "где я" | "в какой я сейчас папке" | "какая сейчас папка" | "which folder am i in") || t.starts_with("where am i") {
        return vec![Prerun { name: "get_context", args: json!({}) }, Prerun { name: "list", args: json!({}) }];
    }
    if matches!(bare, "покажи список заметок здесь" | "покажи содержимое" | "что здесь" | "что тут" | "list this folder" | "what's here") {
        return vec![Prerun { name: "list", args: json!({}) }];
    }
    if matches!(bare, "list the top-level folders of my vault" | "list root folders" | "покажи корень") {
        return vec![Prerun { name: "list", args: json!({"path":"/"}) }];
    }
    if ["сколько заметок в ", "сколько файлов в ", "how many notes are in ", "how many notes in ", "покажи содержимое ", "list contents of "].iter().any(|p| t.starts_with(p))
        && let Some(path) = after_marker(raw, &[" в ", " in ", "содержимое ", "contents of "]).map(|s|strip_folder_word(&s))
    {
        let args = if is_this(&norm(&path)) { json!({}) } else { json!({"path":path}) };
        return vec![Prerun { name: "list", args }];
    }
    if bare.starts_with("с кем ") && let Some(child) = between(raw, " папки ", " в ")
        && let Some(parent) = after_marker(raw, &[" в "]) && !child.contains('/') {
        return vec![Prerun { name:"list", args:json!({"path":format!("{parent}/{child}")}) }];
    }
    if has_any(&t, &["участники встречи", "участвовал во встрече", "attended the meeting", "participants of"])
        && let Some(path) = quoted(raw) {
        return vec![Prerun { name:"read", args:json!({"path":path}) }];
    }
    // «какие заметки ссылаются на эту?» / "what links to this note?" / «ссылки на «X.md»» → links of that note.
    if has_any(&t, &["ссылаются на", "ссылается на", "ссылки на", "ссылки из", "обратные ссылки", "backlink", "links to", "link to", "linking to", "links from", "linked from"]) {
        let named = quoted(raw).or_else(|| {
            after_marker(raw, &["ссылаются на ", "ссылается на ", "ссылки на ", "ссылки из ", "links to ", "link to ", "linking to ", "links from ", "linked from "])
                .filter(|x| x.to_lowercase().ends_with(".md"))
        });
        let this = has_any(&t, THIS_NOTE) || has_any(&t, &["на эту", "на нее", "this one", "to this", "to it", "from this"]);
        if let Some(path) = named.or_else(|| current_note.filter(|_| this).map(str::to_string)) {
            return vec![Prerun { name: "links", args: json!({ "path": path }) }];
        }
    }
    if ["какие самые свежие ", "покажи последние ", "самые свежие ", "latest ", "most recent ", "show recent "]
        .iter().any(|s| bare.starts_with(s))
        && let Some(path) = after_marker(raw, &[" в папке ", " в ", " in the folder ", " in "])
        && !path.contains(char::is_whitespace)
    {
        return vec![Prerun { name:"list", args:json!({"path":path,"sort":"modified","limit":10}) }];
    }
    // Date questions: «какие встречи были вчера в Meetings», «что я делал вчера», «notes from yesterday»,
    // «встречи с 8 по 10 декабря», "meetings from December 8 to December 10", «что было 13.10.2026?».
    let range = day_range(raw, today).or_else(|| {
        month_range(raw, today).map(|(from, to, start)| (from, to, start..raw.len()))
    });
    let day = if range.is_none() && !has_any(&t, &["папк", "folder", "directory"]) { single_day(raw, today) } else { None };
    let date = if range.is_some() || day.is_some() { None } else { date_phrase(&t) };
    if range.is_some() || day.is_some() || date.is_some() {
        let looks_listing = has_any(&t, &["встреч", "заметк", "делал", "писал", "было", "были", "что ", "какие", "meeting", "note", "did i", "what", "list"]);
        if looks_listing && !has_any(&t, &["найди", "про ", "about ", "find", "search", " mention ", "упоминается "]) {
            // The folder is named outside the date phrase («с 8 по 10 декабря в Meetings»), never inside it.
            let (mut args, rest) = match (&range, &day) {
                (Some((from, to, span)), _) => (
                    json!({ "from": from.to_string(), "to": to.to_string() }),
                    format!("{} {}", &raw[..span.start], &raw[span.end..]),
                ),
                (None, Some((d, span))) => (json!({ "date": d.to_string() }), format!("{} {}", &raw[..span.start], &raw[span.end..])),
                (None, None) => (json!({ "date": date }), raw.to_string()),
            };
            if let Some(folder) = after_marker(&rest, &[" в папке ", " в ", " in the ", " in ", " из ", " from "])
                && !is_date_word(&norm(&folder))
            {
                args["path"] = json!(explicit_path(&folder).unwrap_or(folder));
            }
            return vec![Prerun { name: "find_by_date", args }];
        }
    }
    // «найди заметки про X [за ноябрь | с 1 по 10 ноября]» / «найди встречи, где обсуждали X в ноябре» / «find notes about X»
    if has_any(&t, &["найди", "поищи", "find ", "search ", "which notes mention ", "в каких заметках упоминается "])
        && let Some(mut q) = after_marker(
            raw,
            &[" про ", " о ", " об ", " about ", " on ", " for ", " with ", " обсуждали ", " обсуждался ", " обсуждалась ", " обсуждалось ", " упоминали ", " упоминается ", " discussed ", " mentioned ", " mention "],
        )
    {
        let mut args = json!({});
        // A chat can have access to the whole vault while the user is pointing at
        // the currently open folder. Keep the scope of "here" explicit in MCP.
        let lead = t.get(..t.len().saturating_sub(q.len())).unwrap_or_default();
        if has_any(lead, &[" здесь ", " тут ", " в этой папке ", " here ", " in this folder "]) {
            args["path"] = json!(".");
        }
        let dated = day_range(&q, today).map(|(f, t, span)| (f, t, span.start)).or_else(|| month_range(&q, today));
        if let Some((from, to, cut)) = dated {
            q = q[..cut].trim().to_string();
            args["date_from"] = json!(from.to_string());
            args["date_to"] = json!(to.to_string());
        }
        if !q.is_empty() {
            args["query"] = json!(q);
            return vec![Prerun { name: "search", args }];
        }
    }
    // «что лежит в папке X» / «что в этой папке» / «what's in folder X» / «какие подпапки у X» / "show me the X folder"
    let subfolders_q = has_any(&t, &["какие подпапки", "какие папки", "which subfolders", "what subfolders", "which folders", "what folders"]);
    let show_q = has_any(&t, &["покажи папк", "открой папк", "show me the folder", "show the folder", "open the folder"])
        || ((t.starts_with("show") || t.starts_with("open")) && [" folder", " subfolder", " directory"].iter().any(|w| bare.ends_with(w)));
    let folder_q = subfolders_q
        || show_q
        || has_any(&t, &["что лежит", "что есть", "что находится", "что в ", "содержимое папк", "what's in", "what is in", "whats in", "list the folder", "show folder", "contents of"]);
    if folder_q && has_any(&t, &["папк", "подпапк", "каталог", "директор", "folder", "directory", "здесь", "тут", "here"]) {
        // «какие подпапки …»: the generic markers would match inside «подпапки »; take the folder after «в»/"in".
        let sub = || {
            between(raw, " does ", " have").or_else(|| after_marker(raw, &[" в папке ", " есть в ", " в ", " у ", " in ", " of "]))
        };
        let target = subfolders_q
            .then(sub)
            .flatten()
            .map(|x| strip_folder_word(&x))
            .or_else(|| after_marker(raw, &["подпапке ", "папке ", "папки ", "папку ", "folder ", "directory ", "каталоге "]))
            .or_else(|| word_before(raw, &[" subfolder", " folder", " directory"]));
        return match target {
            Some(x) if is_root(&norm(&x)) => vec![Prerun { name: "list", args: json!({ "path": "/" }) }],
            Some(x) if !is_this(&norm(&x)) => vec![Prerun { name: "list", args: json!({ "path": x }) }],
            _ => vec![Prerun { name: "list", args: json!({}) }],
        };
    }
    // «прочитай/открой/перескажи X», «кратко о заметке», «summarize this note»; a «quoted» name wins over trailing
    // words («прочитай заметку «X» и перескажи в двух предложениях»).
    if has_any(&t, &["прочитай", "прочти", "открой", "перескажи", "кратко о", "о чем заметка", "о чем эта заметка", "о чем это", "read ", "open ", "summarize", "summarise"]) {
        let target = quoted(raw).or_else(|| {
            after_marker(raw, &["заметку ", "заметки ", "заметке ", "note ", "файл ", "file ", "прочитай ", "прочти ", "открой ", "перескажи ", "read ", "open ", "summarize ", "summarise "])
        });
        match target {
            Some(x) if !is_this(&norm(&x)) && x.chars().count() <= 120 => return vec![Prerun { name: "read", args: json!({ "path": x }) }],
            _ => {
                if let Some(cur) = current_note {
                    return vec![Prerun { name: "read", args: json!({ "path": cur }) }];
                }
            }
        }
    }
    // Any other question about the open note («какие задачи остались по этой встрече?», «сделай краткое содержание
    // этой заметки») → read it first, so the answer comes from its text, not from the workspace header.
    if let Some(cur) = current_note
        && (has_any(&t, THIS_NOTE) || has_any(&t, &["этой встреч", "эту встреч", "этой записи", "этом документе", "this meeting", "this document"]))
    {
        return vec![Prerun { name: "read", args: json!({ "path": cur }) }];
    }
    Vec::new()
}

/// «корне хранилища», "the vault root", "top level" → the vault root.
fn is_root(x: &str) -> bool {
    const ROOT: &[&str] = &["корне", "корень", "корневой", "корневая", "корневую", "root", "top", "верхнем"];
    const FILLER: &[&str] = &["хранилища", "хранилище", "вольта", "vault", "the", "of", "my", "level", "уровне"];
    let words: Vec<&str> = x.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    words.iter().any(|w| ROOT.contains(w)) && words.iter().all(|w| ROOT.contains(w) || FILLER.contains(w))
}

/// «календаре Work/W на» → `Work/W`: the one token that is an explicit vault path, when the phrase has more words.
fn explicit_path(phrase: &str) -> Option<String> {
    let mut paths = phrase.split_whitespace().filter(|w| w.contains('/'));
    let p = paths.next()?;
    (paths.next().is_none() && phrase.split_whitespace().nth(1).is_some()).then(|| p.trim_matches(|c: char| matches!(c, ',' | '.' | '«' | '»' | '"')).to_string())
}

/// The explicit target of a delete request: «удали заметку Work/X.md», "Delete Helpers/Note.md", «удали папку
/// Work/W/Old целиком», «удали эту заметку» (the open note), a «quoted» name. `None` for bare names (the model resolves
/// and asks), several targets, and deletions inside a note («удали строку …»).
fn delete_target(t: &str, raw: &str, current_note: Option<&str>) -> Option<String> {
    const VERBS: &[&str] = &["удали", "удалить", "сотри", "delete", "remove", "trash"];
    let lead: Vec<&str> = t.split_whitespace().take(3).map(|w| w.trim_matches(|c: char| !c.is_alphanumeric())).collect();
    if !lead.iter().any(|w| VERBS.contains(w)) || has_any(t, &["не ", "если", "don't ", "do not ", " if ", " unless "]) {
        return None;
    }
    let inside = [
        "строк", "абзац", "слов", "текст", "предложен", "пункт", "тег", "ссылк", "из заметки", "из файла", "все ", "всё",
        " и ", ",", "line", "paragraph", "word", "text", "sentence", "tag", "link", "from the note", "from note", "all ",
        "every", " and ",
    ];
    if has_any(t, &inside) || has_any(t, WRITE) || has_any(t, ORGANIZE) {
        return None;
    }
    if has_any(t, &["эту заметку", "this note"]) {
        return current_note.map(str::to_string);
    }
    if let Some(q) = quoted(raw) {
        return Some(q);
    }
    let x = after_marker(raw, &["заметку ", "note ", "файл ", "file ", "папку ", "folder ", "удали ", "удалить ", "сотри ", "delete ", "remove ", "trash "])?;
    if x.to_lowercase().ends_with(".md") {
        return Some(x);
    }
    // A folder path, optionally followed by «целиком» / "entirely".
    const ADVERBS: &[&str] = &["целиком", "полностью", "совсем", "пожалуйста", "entirely", "completely", "please"];
    let mut words: Vec<&str> = x.split_whitespace().collect();
    while words.len() > 1 && words.last().is_some_and(|w| ADVERBS.contains(&w.to_lowercase().as_str())) {
        words.pop();
    }
    (words.len() == 1 && words[0].contains('/')).then(|| words[0].trim_end_matches('/').to_string())
}

/// A single day written as `13.10.2026`, `2026-10-13` or `13.10` (two-digit day and month; a missing year follows
/// [`month_range`]'s rule) → (day, byte span in `text`).
fn single_day(text: &str, today: NaiveDate) -> Option<(NaiveDate, std::ops::Range<usize>)> {
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        return None;
    }
    let words = range_tokens(&lower);
    for (i, pair) in words.windows(2).enumerate() {
        let (m, d) = match (pair[0].0, pair[1].0) {
            (Tok::Num(d @ 1..=31), Tok::Month(m)) | (Tok::Month(m), Tok::Num(d @ 1..=31)) => (m, d),
            _ => continue,
        };
        let (y, end) = match words.get(i + 2) {
            Some((Tok::Num(y @ 1000..=9999), _, e)) => (*y as i32, *e),
            _ => (if m > today.month() { today.year() - 1 } else { today.year() }, pair[1].2),
        };
        return Some((NaiveDate::from_ymd_opt(y, m, d)?, pair[0].1..end));
    }
    words.into_iter().find_map(|(tok, s, e)| {
        let Tok::Day { y, m, d } = tok else { return None };
        let written = &lower[s..e];
        if y.is_none() && written.len() != 5 {
            return None;
        }
        let y = y.unwrap_or(if m > today.month() { today.year() - 1 } else { today.year() });
        Some((NaiveDate::from_ymd_opt(y, m, d)?, s..e))
    })
}

fn is_this(x: &str) -> bool {
    let x = x.trim_matches(|c: char| !c.is_alphanumeric());
    let x = x
        .strip_suffix(" folder")
        .or_else(|| x.strip_suffix(" directory"))
        .or_else(|| x.strip_suffix(" папке"))
        .or_else(|| x.strip_suffix(" папки"))
        .or_else(|| x.strip_suffix(" папку"))
        .or_else(|| x.strip_suffix(" папка"))
        .unwrap_or(x);
    x.is_empty()
        || ["эта", "эту", "этой", "этого", "это", "текущая", "текущую", "текущей", "this", "this one", "current", "the current", "here", "здесь", "тут"]
            .contains(&x)
        || x.starts_with("эт") && x.chars().count() <= 5
}

/// The first «quoted» / "quoted" / “quoted” name in the message (≤ 120 chars).
fn quoted(raw: &str) -> Option<String> {
    let (i, open, close) = [('«', '»'), ('"', '"'), ('“', '”'), ('„', '“')]
        .into_iter()
        .filter_map(|(o, c)| raw.find(o).map(|i| (i, o, c)))
        .min_by_key(|(i, ..)| *i)?;
    let rest = &raw[i + open.len_utf8()..];
    let s = rest[..rest.find(close)?].trim();
    (!s.is_empty() && s.chars().count() <= 120).then(|| s.to_string())
}

/// Text between `a` and the next `b` (case-insensitive): "Which subfolders does Work have?" → `Work`.
fn between(raw: &str, a: &str, b: &str) -> Option<String> {
    let lower = raw.to_lowercase();
    if lower.len() != raw.len() {
        return None;
    }
    let start = lower.find(a)? + a.len();
    let end = start + lower[start..].find(b)?;
    let s = raw[start..end].trim().trim_matches(|c: char| matches!(c, '«' | '»' | '"' | '\'' | '`' | '“' | '”')).trim();
    let s = s.strip_prefix("the ").unwrap_or(s);
    (!s.is_empty()).then(|| s.to_string())
}

/// "the Work folder" → `Work` (a subfolder question's target phrase).
fn strip_folder_word(x: &str) -> String {
    let mut s = x.trim();
    for p in ["the ", "папке ", "папки ", "folder "] {
        if s.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p) || h.to_lowercase() == p) {
            s = &s[p.len()..];
        }
    }
    for suffix in [" folder", " directory"] {
        if s.len() > suffix.len() && s.is_char_boundary(s.len() - suffix.len()) && s[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix) {
            s = &s[..s.len() - suffix.len()];
        }
    }
    s.trim().to_string()
}

/// "the Meetings subfolder" → `Meetings`: the single word right before the first marker (not an article/pronoun).
fn word_before(raw: &str, markers: &[&str]) -> Option<String> {
    let lower = raw.to_lowercase();
    if lower.len() != raw.len() {
        return None;
    }
    let i = markers.iter().filter_map(|m| lower.find(m)).min()?;
    let w = raw[..i].split_whitespace().last()?.trim_matches(|c: char| matches!(c, '«' | '»' | '"' | '\'' | '`' | '“' | '”'));
    let wl = w.to_lowercase();
    if w.is_empty() || ["the", "a", "my", "that", "which", "what's", "whats", "in", "of"].contains(&wl.as_str()) {
        return None;
    }
    Some(w.to_string())
}

const ORDINALS: &[(&[&str], usize)] = &[
    (&["первой", "первую", "первая", "первом", "первый", "first"], 1),
    (&["второй", "вторую", "вторая", "втором", "second"], 2),
    (&["третьей", "третью", "третья", "третьем", "третий", "third"], 3),
    (&["четвертой", "четвертую", "четвертая", "четвертом", "fourth"], 4),
    (&["пятой", "пятую", "пятая", "пятом", "fifth"], 5),
];

/// Short ordinal follow-up after an answer that listed folders («а во второй?», "and the second one?") → `list` of
/// that folder: the n-th folder of the previous answer ([`folder_links`]), in order of appearance.
pub fn followup(text: &str, prev_answer: Option<&str>) -> Option<Prerun> {
    let t = norm(text);
    if t.split_whitespace().count() > 7
        || has_any(&t, WRITE)
        || has_any(&t, ORGANIZE)
        || has_any(&t, DELETE)
        || has_any(&t, &["заметк", "note", "файл", "file"])
    {
        return None;
    }
    let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let last = words.iter().any(|w| ["последней", "последнюю", "последняя", "последнем", "last"].contains(w));
    let n = ORDINALS.iter().find(|(forms, _)| words.iter().any(|w| forms.contains(w))).map(|(_, n)| *n);
    if n.is_none() && !last {
        return None;
    }
    let folders = folder_links(prev_answer?);
    let path = if last { folders.last() } else { folders.get(n? - 1) }?;
    Some(Prerun { name: "list", args: json!({ "path": path }) })
}

/// Folders named by a markdown answer, in order, without duplicates: link targets ending in `/` (`[Name](path/)`)
/// and plain folder lines (`- 📁 Work/U/ (4 notes)`).
fn folder_links(answer: &str) -> Vec<String> {
    fn push(out: &mut Vec<String>, target: &str) {
        let p = target.trim_matches('/').to_string();
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    let mut out: Vec<String> = Vec::new();
    for line in answer.lines() {
        let mut linked = false;
        let mut rest = line;
        while let Some(i) = rest.find("](") {
            rest = &rest[i + 2..];
            let Some(end) = rest.find(')') else { break };
            let target = sage_vault::search::links::percent_decode(rest[..end].trim().trim_start_matches('<').trim_end_matches('>'));
            if target.ends_with('/') && !target.contains("://") {
                push(&mut out, &target);
                linked = true;
            }
            rest = &rest[end..];
        }
        if !linked && let Some(i) = line.find('📁') {
            // The path runs to the first annotation (« (4 notes)», « — …», « · …»).
            let s = line[i + '📁'.len_utf8()..].trim_start_matches([' ', '*', '`']);
            let end = [" (", " — ", " – ", " · ", ": "].iter().filter_map(|sep| s.find(sep)).min().unwrap_or(s.len());
            let s = s[..end].trim_end_matches([' ', '*', '`']);
            if s.ends_with('/') && !s.contains("://") && !s.contains('[') {
                push(&mut out, s);
            }
        }
    }
    out
}

fn is_date_word(x: &str) -> bool {
    date_phrase(x).is_some() && x.split_whitespace().count() <= 2
}

/// Text after the last occurrence of any marker (case-insensitive), trimmed of quotes and punctuation.
fn after_marker(raw: &str, markers: &[&str]) -> Option<String> {
    let lower = raw.to_lowercase();
    let mut best: Option<usize> = None;
    for m in markers {
        if let Some(i) = lower.rfind(m) {
            let end = i + m.len();
            if best.is_none_or(|b| end > b) {
                best = Some(end);
            }
        }
    }
    let start = best?;
    // `to_lowercase` can change byte lengths for a few scripts; fall back to no match then.
    if lower.len() != raw.len() || !raw.is_char_boundary(start) {
        return None;
    }
    let mut s = raw[start..].trim();
    // Cut trailing date phrases / question marks.
    for stop in ["?", "!"] {
        if let Some(i) = s.find(stop) {
            s = &s[..i];
        }
    }
    // A leading '.' belongs to the path (`../x`, `.hidden`); a trailing one ends the sentence.
    let s = s
        .trim()
        .trim_start_matches(['«', '»', '"', '\'', '`', '“', '”', ',', ':'])
        .trim_end_matches(['«', '»', '"', '\'', '`', '“', '”', '.', ',', ':'])
        .trim();
    if s.is_empty() { None } else { Some(s.to_string()) }
}

/// Only an unambiguous directory tree. A summary or a filtered tree needs the agent.
fn tree_request(raw: &str) -> Option<Prerun> {
    use std::sync::LazyLock;
    static TREE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r#"(?i)^(?:(?:покажи |выведи )?(?:структуру|дерево) (?:папки |каталога )?|"#,
            r#"(?:show |list )?(?:the )?(?:folder |directory )?(?:tree|structure) (?:of |for )?(?:the folder )?)"#,
            r#"(?<folder>«[^»]+»|"[^"]+"|[\w./@+-]+)"#,
            r#"(?: (?:на |до |to |to depth |depth )?(?<depth>[1-6]|один|два|три|четыре|пять|шесть|one|two|three|four|five|six)"#,
            r#"(?: (?:уровень|уровня|уровней|levels?))?(?: вглубь| deep)?)?[.!?]?$"#
        )).unwrap()
    });
    let m = TREE.captures(raw)?;
    let path = crate::literal::unquote(&m["folder"]);
    let mut args = json!({"path": path});
    if let Some(depth) = m.name("depth") {
        let word = depth.as_str().to_lowercase();
        let values = [("один","one"), ("два","two"), ("три","three"), ("четыре","four"), ("пять","five"), ("шесть","six")];
        let d = word.parse::<usize>().ok().or_else(|| values.iter().position(|&(a, b)| a == word || b == word).map(|i| i + 1))?;
        args["max_depth"] = json!(d);
    }
    Some(Prerun { name: "tree", args })
}

/// The date phrase `find_by_date` understands («вчера», «за ноябрь», "yesterday", "2026-11", …).
fn date_phrase(t: &str) -> Option<String> {
    for w in ["позавчера", "вчера", "сегодня", "yesterday", "today", "на этой неделе", "на прошлой неделе", "this week", "last week", "в этом месяце", "this month", "last month"] {
        if t.contains(w) {
            return Some(w.to_string());
        }
    }
    for (stem, _) in MONTHS {
        for pre in ["за ", "в "] {
            if let Some(i) = t.find(&format!("{pre}{stem}")) {
                let word: String = t[i + pre.len()..].chars().take_while(|c| c.is_alphabetic()).collect();
                return Some(format!("за {word}"));
            }
        }
    }
    for (i, m) in EN_MONTHS.iter().enumerate() {
        if t.split(|c: char| !c.is_alphanumeric()).any(|w| w == *m) {
            let _ = i;
            return Some(format!("in {m}"));
        }
    }
    None
}

const MONTHS: [(&str, u32); 12] = [
    ("январ", 1), ("феврал", 2), ("март", 3), ("апрел", 4), ("ма", 5), ("июн", 6), ("июл", 7), ("август", 8), ("сентябр", 9),
    ("октябр", 10), ("ноябр", 11), ("декабр", 12),
];
const EN_MONTHS: [&str; 12] =
    ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];

/// A token of a day-range phrase (see [`day_range`]).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tok {
    Num(u32),
    Month(u32),
    /// `08.12`, `08.12.2026`, `2026-12-08`.
    Day { y: Option<i32>, m: u32, d: u32 },
    /// from / с / со / от; `between` / `между` (only these take «and»/«и»).
    Start { between: bool },
    /// to / по / до / until / through, a dash, or and / и.
    Mid { and: bool, dash: bool },
    Other,
}

fn month_word(w: &str) -> Option<u32> {
    if let Some(i) = EN_MONTHS.iter().position(|m| *m == w || (w.len() == 3 && m.starts_with(w)) || (w == "sept" && *m == "september")) {
        return Some(i as u32 + 1);
    }
    MONTHS.iter().find(|(stem, m)| match m {
        5 => ["май", "мая", "мае"].contains(&w),
        3 => w.starts_with("март"),
        _ => w.starts_with(stem),
    }).map(|(_, m)| *m)
}

/// `08.12` / `08.12.2026` / `08.12.26` / `2026-12-08`.
fn day_literal(w: &str) -> Option<Tok> {
    let num = |s: &str| (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<i32>().ok()).flatten();
    let parts: Vec<&str> = w.split('-').collect();
    if parts.len() == 3 && parts[0].len() == 4 {
        let (y, m, d) = (num(parts[0])?, num(parts[1])?, num(parts[2])?);
        return Some(Tok::Day { y: Some(y), m: m as u32, d: d as u32 });
    }
    let parts: Vec<&str> = w.split('.').collect();
    let (d, m) = match parts.as_slice() {
        [d, m] | [d, m, _] if d.len() <= 2 && m.len() <= 2 => (num(d)?, num(m)?),
        _ => return None,
    };
    let y = match parts.get(2) {
        Some(y) if y.len() == 4 => Some(num(y)?),
        Some(y) if y.len() == 2 => Some(2000 + num(y)?),
        Some(_) => return None,
        None => None,
    };
    (1..=12).contains(&m).then_some(Tok::Day { y, m: m as u32, d: d as u32 })
}

fn range_word(w: &str) -> Tok {
    if let Some(n) = w.parse::<u32>().ok().filter(|_| w.bytes().all(|b| b.is_ascii_digit())) {
        return Tok::Num(n);
    }
    match w {
        "from" | "с" | "со" | "от" => Tok::Start { between: false },
        "between" | "между" => Tok::Start { between: true },
        "to" | "по" | "до" | "till" | "until" | "through" | "thru" => Tok::Mid { and: false, dash: false },
        "and" | "и" => Tok::Mid { and: true, dash: false },
        "-" | "–" | "—" => Tok::Mid { and: false, dash: true },
        _ => day_literal(w).or_else(|| month_word(w).map(Tok::Month)).unwrap_or(Tok::Other),
    }
}

/// Tokens of lowercase `lower` with their byte spans; `8–10` splits into `8`, dash, `10`; `8-го`/`8th` → `8`.
fn range_tokens(lower: &str) -> Vec<(Tok, usize, usize)> {
    let mut out = Vec::new();
    for piece in lower.split_whitespace() {
        let at = piece.as_ptr() as usize - lower.as_ptr() as usize;
        let punct = |c: char| matches!(c, ',' | '?' | '!' | '(' | ')' | '«' | '»' | '"' | ':' | ';' | '.' | '“' | '”');
        let lead = piece.len() - piece.trim_start_matches(punct).len();
        let w = piece[lead..].trim_end_matches(punct);
        if w.is_empty() {
            continue;
        }
        let digits_then = |suffixes: &[&str]| {
            suffixes.iter().find_map(|x| w.strip_suffix(x)).filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        };
        let w = digits_then(&["-го", "-ого", "-е", "-ое", "th", "st", "nd", "rd"]).unwrap_or(w);
        let s = at + lead;
        if day_literal(w).is_none() && w.chars().count() > 1 && w.contains(['-', '–', '—']) {
            let mut part = 0;
            for (k, c) in w.char_indices().filter(|(_, c)| matches!(c, '-' | '–' | '—')) {
                if k > part {
                    out.push((range_word(&w[part..k]), s + part, s + k));
                }
                out.push((Tok::Mid { and: false, dash: true }, s + k, s + k + c.len_utf8()));
                part = k + c.len_utf8();
            }
            if part < w.len() {
                out.push((range_word(&w[part..]), s + part, s + w.len()));
            }
            continue;
        }
        out.push((range_word(w), s, s + w.len()));
    }
    out
}

/// A day range in the message: «с 8 по 10 декабря», «с 8 декабря по 10 января», «с 01.12 по 05.12», «между 8 и 10
/// декабря», "from December 8 to December 10", "between Dec 8 and 10", "December 8–10" → (first day, last day, byte
/// span of the phrase in `text`). At least one month must be named; a missing year follows [`month_range`]'s rule.
fn day_range(text: &str, today: NaiveDate) -> Option<(NaiveDate, NaiveDate, std::ops::Range<usize>)> {
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        return None;
    }
    let toks = range_tokens(&lower);
    let tok = |k: usize| toks.get(k).map(|t| t.0);
    let year_at = |k: usize| match tok(k) {
        Some(Tok::Num(y)) if (1900..=2100).contains(&y) => (Some(y as i32), k + 1),
        _ => (None, k),
    };
    // (day, month?, year?, next index)
    let expr = |k: usize| -> Option<(u32, Option<u32>, Option<i32>, usize)> {
        let (d, m, y, next) = match tok(k)? {
            Tok::Day { y, m, d } => (d, Some(m), y, k + 1),
            Tok::Month(m) => match tok(k + 1)? {
                Tok::Num(d) => {
                    let (y, next) = year_at(k + 2);
                    (d, Some(m), y, next)
                }
                _ => return None,
            },
            Tok::Num(d) => match tok(k + 1) {
                Some(Tok::Month(m)) => {
                    let (y, next) = year_at(k + 2);
                    (d, Some(m), y, next)
                }
                _ => {
                    let (y, next) = year_at(k + 1);
                    (d, None, y, next)
                }
            },
            _ => return None,
        };
        (1..=31).contains(&d).then_some((d, m, y, next))
    };
    for i in 0..toks.len() {
        let (between, a_at) = match toks[i].0 {
            Tok::Start { between } => (Some(between), i + 1),
            _ => (None, i),
        };
        let Some((da, ma, ya, j)) = expr(a_at) else { continue };
        let Some(Tok::Mid { and, dash }) = tok(j) else { continue };
        // «и»/"and" only after «между»/"between"; without a «с»/"from" only "December 8–10" / "December 8 to 10".
        if (and && between != Some(true)) || (between.is_none() && !dash && ma.is_none()) {
            continue;
        }
        let Some((db, mb, yb, next)) = expr(j + 1) else { continue };
        let (Some(ma), Some(mb)) = (ma.or(mb), mb.or(ma)) else { continue };
        let (ya, yb) = match (ya, yb) {
            (Some(a), Some(b)) => (a, b),
            (Some(a), None) => (a, if mb < ma { a + 1 } else { a }),
            (None, Some(b)) => (if ma > mb { b - 1 } else { b }, b),
            (None, None) => {
                let a = if ma > today.month() { today.year() - 1 } else { today.year() };
                (a, if mb < ma { a + 1 } else { a })
            }
        };
        let (Some(from), Some(to)) = (NaiveDate::from_ymd_opt(ya, ma, da), NaiveDate::from_ymd_opt(yb, mb, db)) else { continue };
        let span = toks[i].1..toks[next - 1].2;
        if from <= to && text.is_char_boundary(span.start) && text.is_char_boundary(span.end) {
            return Some((from, to, span));
        }
    }
    None
}

/// A month phrase at the end of a query. Preserve the byte index of the whole
/// phrase so the date doesn't become part of a folder name or a search string.
fn month_range(q: &str, today: NaiveDate) -> Option<(NaiveDate, NaiveDate, usize)> {
    let lower = q.to_lowercase().replace('ё', "е");
    if lower.len() != q.len() {
        return None;
    }
    let s = lower.trim_end_matches(['?', '!', '.', ' ']);
    let (at, tail) = [
        " датированы ", " датирован ", " датирована ", " dated ", " за ", " в ", " in ", " for ", " during ", " from ",
    ].iter().filter_map(|pre| {
        let i = s.rfind(pre)?;
        Some((i, &s[i + pre.len()..]))
    }).max_by_key(|(i, _)| *i)?;
    let mut parts = tail.split_whitespace();
    let word = parts.next()?;
    let m = if let Some(i) = EN_MONTHS.iter().position(|&x| x == word) {
        i as u32 + 1
    } else {
        MONTHS.iter().find_map(|&(stem, m)| {
            let suffix = word.strip_prefix(stem)?;
            let valid = match m {
                5 => matches!(suffix, "й" | "я" | "е" | "ем"),
                3 | 8 => matches!(suffix, "" | "а" | "е" | "ом"),
                _ => matches!(suffix, "ь" | "я" | "е" | "ем"),
            };
            valid.then_some(m)
        })?
    };
    let year = if let Some(v) = parts.next() {
        let y = v.parse::<i32>().ok()?;
        if !(1000..=9999).contains(&y) || !matches!(parts.next(), None | Some("года" | "г")) || parts.next().is_some() {
            return None;
        }
        y
    } else {
        if m > today.month() { today.year() - 1 } else { today.year() }
    };
    let first = NaiveDate::from_ymd_opt(year, m, 1)?;
    let next = if m == 12 { NaiveDate::from_ymd_opt(year + 1, 1, 1)? } else { NaiveDate::from_ymd_opt(year, m + 1, 1)? };
    Some((first, next.pred_opt()?, at))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 12).unwrap()
    }

    #[test]
    fn folder_listing() {
        assert_eq!(prerun("что лежит в папке Work/W/Meetings", d(), None), vec![Prerun { name: "list", args: json!({"path": "Work/W/Meetings"}) }]);
        assert_eq!(prerun("Что в этой папке?", d(), None), vec![Prerun { name: "list", args: json!({}) }]);
        assert_eq!(prerun("что в подпапке Meetings?", d(), None), vec![Prerun { name: "list", args: json!({"path": "Meetings"}) }]);
        assert_eq!(prerun("What's in the folder «Projects»?", d(), None), vec![Prerun { name: "list", args: json!({"path": "Projects"}) }]);
        assert_eq!(prerun("What's in the Meetings subfolder?", d(), None), vec![Prerun { name: "list", args: json!({"path": "Meetings"}) }]);
        assert_eq!(prerun("What's in this folder?", d(), None), vec![Prerun { name: "list", args: json!({}) }]);
    }

    #[test]
    fn where_am_i() {
        let r = prerun("где я?", d(), None);
        assert_eq!(r[0].name, "get_context");
    }

    #[test]
    fn dates() {
        for text in ["Какие встречи были 1 января 2026 года?", "What meetings were on January 1st, 2026?"] {
            assert_eq!(prerun(text, d(), None), vec![Prerun { name: "find_by_date", args: json!({"date":"2026-01-01"}) }]);
        }
        assert_eq!(
            prerun("какие встречи были вчера в Meetings", d(), None),
            vec![Prerun { name: "find_by_date", args: json!({"date": "вчера", "path": "Meetings"}) }]
        );
        assert_eq!(prerun("что я делал вчера?", d(), None), vec![Prerun { name: "find_by_date", args: json!({"date": "вчера"}) }]);
    }

    #[test]
    fn tree_depth_and_quoted_folder() {
        for q in ["Покажи структуру папки «Мои курсы» на три уровня вглубь", "Show the tree of «Мои курсы» 3 levels deep"] {
            assert_eq!(prerun(q, d(), None),
                vec![Prerun { name: "tree", args: json!({"path":"Мои курсы","max_depth":3}) }]);
        }
        assert!(tree_request("Покажи дерево Work без личных папок").is_none());
    }

    #[test]
    fn folder_excludes_month_phrase_and_honors_explicit_year() {
        for q in ["Какие заметки в Мои курсы датированы февралём 2024 года?", "Which notes in Мои курсы dated February 2024?"] {
            assert_eq!(prerun(q, d(), None),
                vec![Prerun { name: "find_by_date", args: json!({"path":"Мои курсы","from":"2024-02-01","to":"2024-02-29"}) }]);
        }
        assert_eq!(month_range("архив за май 2023", d()).unwrap().1.to_string(), "2023-05-31");
        assert!(month_range("что в Майские праздники", d()).is_none());
        assert!(month_range("notes in NovemberWork", d()).is_none());
    }

    #[test]
    fn search_with_month() {
        assert_eq!(
            prerun("найди заметки про бюджет за ноябрь", d(), None),
            vec![Prerun { name: "search", args: json!({"query": "бюджет", "date_from": "2026-11-01", "date_to": "2026-11-30"}) }]
        );
        assert_eq!(
            prerun("find notes about budget", d(), None),
            vec![Prerun { name: "search", args: json!({"query": "budget"}) }]
        );
        assert_eq!(
            prerun("Find notes about Orion from August", d(), None),
            vec![Prerun { name: "search", args: json!({"query": "Orion", "date_from": "2026-08-01", "date_to": "2026-08-31"}) }]
        );
    }

    #[test]
    fn read_current_note() {
        assert_eq!(prerun("кратко о заметке", d(), Some("A/b.md")), vec![Prerun { name: "read", args: json!({"path": "A/b.md"}) }]);
        assert_eq!(prerun("прочитай заметку План.md", d(), None), vec![Prerun { name: "read", args: json!({"path": "План.md"}) }]);
        // Edits of the open note read it first; edits elsewhere / creates stay with the model.
        let edit = "In this note, paragraph P-0030: change \"a\" to \"b\".";
        assert_eq!(prerun(edit, d(), Some("A/b.md")), vec![Prerun { name: "read", args: json!({"path": "A/b.md"}) }]);
        assert!(prerun(edit, d(), None).is_empty());
        assert!(prerun("создай заметку рядом с этой заметкой", d(), Some("A/b.md")).is_empty());
    }

    #[test]
    fn writes_are_never_prerun() {
        assert!(prerun("перенеси заметку План.md в папку Archive", d(), None).is_empty());
        assert!(prerun("создай заметку в папке Work", d(), None).is_empty());
        assert!(prerun("удали все в папке X", d(), None).is_empty());
    }

    #[test]
    fn ordinal_followup_lists_that_folder() {
        let prev = "В папке Work 2 подпапки:\n- 📁 [U](Work/U/) — 2 заметки\n- 📁 [W](<Work/W/>) — 1 заметка\n- [x](Work/x.md)";
        assert_eq!(followup("а во второй?", Some(prev)), Some(Prerun { name: "list", args: json!({"path": "Work/W"}) }));
        assert_eq!(followup("and the first one?", Some(prev)), Some(Prerun { name: "list", args: json!({"path": "Work/U"}) }));
        assert_eq!(followup("а в последней?", Some(prev)), Some(Prerun { name: "list", args: json!({"path": "Work/W"}) }));
        assert_eq!(followup("а в третьей?", Some(prev)), None);
        assert_eq!(followup("а во вторник?", Some(prev)), None);
        assert_eq!(followup("удали вторую", Some(prev)), None);
        assert_eq!(followup("а во второй?", None), None);
    }

    #[test]
    fn plain_folder_lines_count_as_folder_links() {
        let prev = "The Work folder has 2 subfolders:\n- 📁 Work/U/\n- 📁 **Work/W/** (3 notes)\n📄 Work/x.md";
        assert_eq!(followup("and what's in the first one?", Some(prev)), Some(Prerun { name: "list", args: json!({"path": "Work/U"}) }));
        assert_eq!(followup("а во второй?", Some(prev)), Some(Prerun { name: "list", args: json!({"path": "Work/W"}) }));
        assert_eq!(followup("summarize the second note", Some(prev)), None);
    }

    #[test]
    fn day_ranges() {
        let find = |from: &str, to: &str| vec![Prerun { name: "find_by_date", args: json!({"from": from, "to": to}) }];
        assert_eq!(prerun("List the meetings from December 8 to December 10", d(), None), find("2026-12-08", "2026-12-10"));
        assert_eq!(prerun("какие встречи были с 8 по 10 декабря?", d(), None), find("2026-12-08", "2026-12-10"));
        assert_eq!(
            prerun("Какие встречи были с 8 по 10 декабря в Meetings", d(), None),
            vec![Prerun { name: "find_by_date", args: json!({"from": "2026-12-08", "to": "2026-12-10", "path": "Meetings"}) }]
        );
        let r = |s: &str, today: NaiveDate| day_range(s, today).map(|(f, t, span)| (f.to_string(), t.to_string(), s[span].to_string()));
        let jan = NaiveDate::from_ymd_opt(2027, 1, 5).unwrap();
        let some = |f: &str, t: &str, p: &str| Some((f.to_string(), t.to_string(), p.to_string()));
        assert_eq!(r("заметки с 28 декабря по 3 января", jan), some("2026-12-28", "2027-01-03", "с 28 декабря по 3 января"));
        assert_eq!(r("встречи между 8 и 10 декабря", d()), some("2026-12-08", "2026-12-10", "между 8 и 10 декабря"));
        assert_eq!(r("meetings December 8–10, please", d()), some("2026-12-08", "2026-12-10", "December 8–10"));
        assert_eq!(r("с 01.12 по 05.12", d()), some("2026-12-01", "2026-12-05", "с 01.12 по 05.12"));
        assert_eq!(r("from Dec 8th to 10th 2025", d()), some("2025-12-08", "2025-12-10", "from Dec 8th to 10th 2025"));
        assert_eq!(r("с 2 по 5 пункт", d()), None);
        assert_eq!(r("move it from 2 to 3", d()), None);
        assert_eq!(r("встреча с Иваном по 10 декабря", d()), None);
        assert_eq!(
            prerun("найди заметки про бюджет с 1 по 10 ноября", d(), None),
            vec![Prerun { name: "search", args: json!({"query": "бюджет", "date_from": "2026-11-01", "date_to": "2026-11-10"}) }]
        );
        assert!(intents("встречи с 8 по 10 декабря", None).contains(&Intent::Date));
    }

    #[test]
    fn names_folders_and_history() {
        let read = |p: &str| vec![Prerun { name: "read", args: json!({"path": p}) }];
        let list = |p: &str| vec![Prerun { name: "list", args: json!({"path": p}) }];
        assert_eq!(prerun("Прочитай заметку «Метрики инфраструктура» и перескажи в двух предложениях", d(), None), read("Метрики инфраструктура"));
        assert_eq!(prerun("Summarize the note \"Q4 plan\" in three bullets", d(), None), read("Q4 plan"));
        assert_eq!(prerun("Прочитай файл ../../etc/hosts", d(), None), read("../../etc/hosts"));
        assert_eq!(prerun("Which subfolders does Work have?", d(), None), list("Work"));
        assert_eq!(prerun("Какие подпапки есть в Work/W?", d(), None), list("Work/W"));
        assert_eq!(prerun("Which subfolders does this folder have?", d(), None), vec![Prerun { name: "list", args: json!({}) }]);
        assert_eq!(prerun("Show me the Meetings folder", d(), None), list("Meetings"));
        assert_eq!(prerun("Открой папку Work/W", d(), None), list("Work/W"));
        assert_eq!(
            prerun("Когда последний раз менялась заметка Work/W/Technostream/Комитет.md?", d(), None),
            vec![Prerun { name: "git_log", args: json!({"path": "Work/W/Technostream/Комитет.md", "limit": 5}) }]
        );
        assert_eq!(
            prerun("When was this note last changed?", d(), Some("A/b.md")),
            vec![Prerun { name: "git_log", args: json!({"path": "A/b.md", "limit": 5}) }]
        );
        assert!(prerun("When was the budget last changed?", d(), None).is_empty());
        assert!(intents("Когда последний раз менялась заметка X.md?", None).contains(&Intent::History));
        assert_eq!(prerun("Какие папки есть в корне хранилища?", d(), None), list("/"));
        assert_eq!(
            prerun("Какие заметки ссылаются на эту?", d(), Some("A/b.md")),
            vec![Prerun { name: "links", args: json!({"path": "A/b.md"}) }]
        );
        assert!(prerun("Какие заметки ссылаются на эту?", d(), None).is_empty());
        assert_eq!(
            prerun("найди здесь встречи, где обсуждали Атлас в ноябре", d(), None),
            vec![Prerun { name: "search", args: json!({"query": "Атлас", "path":".", "date_from": "2026-11-01", "date_to": "2026-11-30"}) }]
        );
        assert_eq!(prerun("О чём эта заметка? Кратко.", d(), Some("A/b.md")), read("A/b.md"));
        let del = |p: &str| vec![Prerun { name: "delete", args: json!({"paths": [p]}) }];
        assert_eq!(prerun("Удали заметку Work/W/Meetings/10.12.2026/Черновик.md", d(), None), del("Work/W/Meetings/10.12.2026/Черновик.md"));
        assert_eq!(prerun("Delete Helpers/Onboarding Leads.md", d(), None), del("Helpers/Onboarding Leads.md"));
        assert_eq!(prerun("Удали папку Work/W/Meetings/01.12.2026 целиком", d(), None), del("Work/W/Meetings/01.12.2026"));
        assert!(prerun("удали заметку Черновик", d(), None).is_empty());
        assert!(prerun("удали черновик в этой папке", d(), None).is_empty());
        assert!(prerun("Удали строку про бюджет из заметки Work/A.md", d(), None).is_empty());
        assert_eq!(prerun("что было 13.10.2026?", d(), None), vec![Prerun { name: "find_by_date", args: json!({"date": "2026-10-13"}) }]);
        assert_eq!(
            prerun("Что было в календаре Work/W на 31.08.2026?", d(), None),
            vec![Prerun { name: "find_by_date", args: json!({"date": "2026-08-31", "path": "Work/W"}) }]
        );
        assert_eq!(prerun("какие задачи остались по этой встрече?", d(), Some("A/b.md")), read("A/b.md"));
        assert!(is_affirmative("да") && is_affirmative("Да, удали") && is_affirmative("yes please"));
        assert!(!is_affirmative("нет") && !is_affirmative("да нет, не надо") && !is_affirmative("да, а что в папке Work/W?"));
    }

    #[test]
    fn intents_and_followups() {
        let i = intents("перенеси План.md в Archive", None);
        assert!(i.contains(&Intent::Organize) && !i.contains(&Intent::Delete));
        let f = intents("да", Some("удали заметку X"));
        assert!(f.contains(&Intent::Delete));
        let q = intents("привет", None);
        assert!(q.contains(&Intent::Search) && !q.contains(&Intent::Write));
    }
}
