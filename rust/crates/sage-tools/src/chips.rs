//! Step-card labels (spec 06 §4.1): the present-tense running label and the done count summary, from
//! `sage_core::localization` `Key::ChatStep*`. Past-tense done labels are the UI's (`trace::done_label`).

use sage_core::localization::{AppLanguage, Key, fill, plural_in, tr};
use serde_json::Value;

use crate::types::{Chip, ChipKind};

fn arg<'a>(args: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| match &args[*k] {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim()),
        Value::Array(a) => a.first().and_then(Value::as_str),
        _ => None,
    })
}

fn name_of(p: &str) -> String {
    let last = p.trim_end_matches('/').rsplit('/').next().unwrap_or(p);
    last.strip_suffix(".md").unwrap_or(last).to_string()
}

/// The label shown while a call runs (from the tool name + raw args; args may be invalid).
pub fn running(name: &str, args: &Value, lang: AppLanguage) -> Chip {
    let path = arg(args, &["path", "paths", "folder", "note", "target"]);
    let title = || path.map(name_of).unwrap_or_default();
    let with = |key: Key, slot: &str, value: &str| fill(tr(lang, key), &[(slot, value)]);
    let target = path.map(str::to_string);
    let (kind, icon, text, target) = match name {
        "get_context" => (ChipKind::Context, "🧭", tr(lang, Key::ChatStepCheckingContext).to_string(), None),
        "list" | "tree" => {
            let t = path.filter(|p| *p != ".").map(|p| p.trim_end_matches('/').to_string());
            let shown = match t.as_deref() {
                None => tr(lang, Key::ChatStepPathCurrentFolder).to_string(),
                Some("" | "/") => tr(lang, Key::ChatStepPathWholeVault).to_string(),
                Some(p) => p.to_string(),
            };
            (ChipKind::Folder, "📂", with(Key::ChatStepListing, "path", &shown), t)
        }
        "read" => (ChipKind::Note, "📄", with(Key::ChatStepReading, "title", &title()), target),
        "frontmatter" => (ChipKind::Tag, "🏷", with(Key::ChatStepReadingProperties, "title", &title()), target),
        "search" => (ChipKind::Search, "🔎", with(Key::ChatStepSearching, "query", arg(args, &["query", "q", "text"]).unwrap_or_default()), target),
        "find_by_date" => (ChipKind::Search, "🔎", with(Key::ChatStepFindingByDate, "date", arg(args, &["date", "from"]).unwrap_or_default()), target),
        "links" => (ChipKind::Link, "🔗", with(Key::ChatStepCheckingLinks, "title", &title()), target),
        "tags" => (ChipKind::Tag, "🏷", tr(lang, Key::ChatStepLookingAtTags).to_string(), target),
        "notes_with_tag" => {
            let t = arg(args, &["tag"]).unwrap_or_default().trim_start_matches('#');
            (ChipKind::Tag, "🏷", with(Key::ChatStepFindingTagged, "tag", t), None)
        }
        "git_log" | "git_diff" | "git_show" => {
            let text = match path {
                Some(p) => with(Key::ChatStepLookingAtHistoryOf, "title", &name_of(p)),
                None => tr(lang, Key::ChatStepLookingAtHistory).to_string(),
            };
            (ChipKind::History, "🕘", text, target)
        }
        "create_note" => (ChipKind::Write, "✍️", with(Key::ChatStepCreating, "title", &title()), target),
        "create_folder" => (ChipKind::Write, "📁", with(Key::ChatStepCreatingFolder, "title", &title()), target),
        "edit" | "append" | "set_frontmatter" | "add_tag" | "remove_tag" => (ChipKind::Write, "✍️", with(Key::ChatStepEditing, "title", &title()), target),
        "move" => (ChipKind::Write, "✍️", with(Key::ChatStepMoving, "title", &title()), target),
        "rename" => (ChipKind::Write, "✍️", with(Key::ChatStepRenaming, "title", &title()), target),
        "delete" => (ChipKind::Delete, "🗑", with(Key::ChatStepDeleting, "title", &title()), target),
        other => (ChipKind::Context, "⚙️", other.to_string(), None),
    };
    Chip { kind, icon: icon.into(), text, summary: None, target, hidden: name == "get_context" }
}

/// The done summary for a successful read tool result (`data` = structured result).
pub fn summary(name: &str, data: &Value, lang: AppLanguage) -> Option<String> {
    let n = |k: &str| data[k].as_u64().unwrap_or(0);
    let len = |k: &str| data[k].as_array().map_or(0, Vec::len) as u64;
    let count = |key: Key, n: u64| plural_in(lang, key, i64::try_from(n).unwrap_or(i64::MAX));
    match name {
        "list" => Some(format!("{}, {}", count(Key::ChatStepNotes, n("direct_notes")), count(Key::ChatStepFolders, n("direct_folders")))),
        "tree" => Some(count(Key::ChatStepNotes, n("notes"))),
        "read" => {
            let mut s = count(Key::ChatStepLines, n("total_lines"));
            let first = data["offset_line"].as_u64().unwrap_or(1);
            if data["truncated"].as_bool() == Some(true) || first > 1 {
                s.push_str(&fill(tr(lang, Key::ChatStepShowingRange), &[("a", &first.to_string()), ("b", &n("last_line").to_string())]));
            }
            Some(s)
        }
        "search" | "find_by_date" | "notes_with_tag" => Some(count(Key::ChatStepSearchResults, n("total"))),
        "tags" => Some(count(Key::ChatStepTagsCount, n("total"))),
        "links" => Some(count(Key::ChatStepLinksCount, len("outgoing") + len("incoming"))),
        "frontmatter" => Some(count(Key::ChatStepPropertiesCount, data["frontmatter"].as_object().map_or(0, |m| m.len()) as u64)),
        "git_log" => Some(count(Key::ChatStepCommitsCount, len("commits"))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn labels() {
        let c = running("list", &json!({"path": "Work/W/Meetings"}), AppLanguage::Ru);
        assert_eq!(c.text, "Смотрю Work/W/Meetings…");
        assert_eq!(c.icon, "📂");
        assert_eq!(running("list", &json!({}), AppLanguage::En).text, "Looking at the current folder…");
        assert_eq!(running("tree", &json!({"path": "/"}), AppLanguage::Ru).text, "Смотрю всё хранилище…");
        assert!(running("get_context", &json!({}), AppLanguage::En).hidden);
        assert_eq!(running("read", &json!({"path": "A/План.md"}), AppLanguage::Ru).text, "Читаю «План»…");
        assert_eq!(running("read", &json!({"path": "A/Plan.md"}), AppLanguage::En).text, "Reading “Plan”…");
        assert_eq!(running("git_log", &json!({}), AppLanguage::Ru).text, "Смотрю историю…");
        assert_eq!(running("notes_with_tag", &json!({"tag": "#idea"}), AppLanguage::En).text, "Finding notes tagged #idea…");
        assert_eq!(running("delete", &json!({"paths": ["A/B.md"]}), AppLanguage::Ru).text, "Удаляю «B»…");
    }

    #[test]
    fn summaries() {
        assert_eq!(summary("list", &json!({"direct_notes": 12, "direct_folders": 3}), AppLanguage::Ru).unwrap(), "12 заметок, 3 папки");
        assert_eq!(summary("list", &json!({"direct_notes": 1, "direct_folders": 21}), AppLanguage::Ru).unwrap(), "1 заметка, 21 папка");
        assert_eq!(summary("search", &json!({"total": 21}), AppLanguage::Ru).unwrap(), "21 результат");
        assert_eq!(summary("tree", &json!({"notes": 1}), AppLanguage::En).unwrap(), "1 note");
        assert_eq!(
            summary("read", &json!({"total_lines": 120, "truncated": true, "offset_line": 1, "last_line": 80}), AppLanguage::Ru).unwrap(),
            "120 строк, показаны 1–80"
        );
        assert_eq!(summary("git_log", &json!({"commits": [{}, {}]}), AppLanguage::En).unwrap(), "2 commits");
        assert_eq!(summary("delete", &json!({}), AppLanguage::En), None);
    }
}
