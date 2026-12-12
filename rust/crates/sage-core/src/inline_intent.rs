//! Inline AI (⌘J) intent rules (`EditorViewModel.inlineIntent` / `isPureDeletion`): deterministic
//! classification of the user's prompt — apply as an edit of the selection, or show as an answer.

use crate::text::{is_swift_whitespace_or_newline, trim_ws_nl};

/// How an inline result is applied (`InlineApply`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InlineApply {
    Edit,
    Answer,
}

const EDIT_VERBS: &[&str] = &[
    "перефраз",
    "упрост",
    "сократ",
    "расшир",
    "перепиш",
    "замен",
    "исправ",
    "правь",
    "поправь",
    "переведи",
    "переведите",
    "удали",
    "убери",
    "вычеркни",
    "оформи",
    "дополни",
    "допиши",
    "продолж",
    "сделай ",
    "rewrite",
    "rephrase",
    "simplify",
    "shorten",
    "expand",
    "replace",
    "fix ",
    "translate",
    "delete",
    "remove",
    "continue",
    "make it",
    "turn into",
];

const ASK_STARTERS: [&str; 23] = [
    "что",
    "почему",
    "зачем",
    "как ",
    "какой",
    "какая",
    "кто",
    "когда",
    "где",
    "сколько",
    "о чём",
    "о чем",
    "объясни",
    "расскажи",
    "поясни",
    "what",
    "why",
    "how",
    "who",
    "when",
    "where",
    "explain",
    "tell",
];

/// Edit verbs → edit; a question → answer; empty/unclear → edit with a selection, else answer.
pub fn inline_intent(prompt: &str, has_selection: bool) -> InlineApply {
    let lower = prompt.to_lowercase();
    let p = trim_ws_nl(&lower);
    let fallback = if has_selection {
        InlineApply::Edit
    } else {
        InlineApply::Answer
    };
    if p.is_empty() {
        return fallback;
    }
    if EDIT_VERBS.iter().any(|v| p.contains(v)) {
        return InlineApply::Edit;
    }
    if p.ends_with('?') {
        return InlineApply::Answer;
    }
    if ASK_STARTERS.iter().any(|s| p.starts_with(s)) {
        return InlineApply::Answer;
    }
    fallback
}

const FILLERS: [&str; 23] = [
    " выделенный ",
    " выделенное ",
    " выделенную ",
    " выделенный текст ",
    " выделенный фрагмент ",
    " выделение ",
    " это ",
    " этот ",
    " эту ",
    " текст ",
    " фрагмент ",
    " пожалуйста ",
    " весь ",
    " всё ",
    " все ",
    " the ",
    " selected ",
    " selection ",
    " this ",
    " text ",
    " please ",
    " highlighted ",
    " whole ",
];

const DELETE_VERBS: [&str; 11] = [
    "удали",
    "удалить",
    "убери",
    "убрать",
    "сотри",
    "стереть",
    "вычеркни",
    "delete",
    "remove",
    "erase",
    "clear",
];

/// The prompt is exactly "delete the selection" (the code deletes it; no model call). «удали лишние
/// пробелы» is not — a target remains.
pub fn is_pure_deletion(raw: &str) -> bool {
    let mut p = format!(" {} ", raw.to_lowercase());
    for f in FILLERS {
        p = p.replace(f, " ");
    }
    let mut tokens = p
        .split(is_swift_whitespace_or_newline)
        .filter(|t| !t.is_empty());
    match (tokens.next(), tokens.next()) {
        (Some(only), None) => DELETE_VERBS.contains(&only),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    //! Port of the inline-intent tests of `EditorFeature/Tests/EditorViewModelTests.swift` (5 tests).
    use super::*;

    #[test]
    fn test_inline_intent_edit_verbs() {
        for p in [
            "перефразируй",
            "упрости текст",
            "сократи",
            "замени Артема на Игоря",
            "перепиши покороче",
            "исправь ошибки",
            "переведи на английский",
            "rewrite this",
            "simplify",
            "make it shorter",
        ] {
            assert_eq!(inline_intent(p, true), InlineApply::Edit, "{p}");
        }
    }

    #[test]
    fn test_inline_intent_questions() {
        for p in [
            "что выделено?",
            "о чём этот текст",
            "почему так",
            "объясни это",
            "what is this",
            "how does it work",
        ] {
            assert_eq!(inline_intent(p, true), InlineApply::Answer, "{p}");
        }
    }

    #[test]
    fn test_inline_intent_empty_with_selection_is_edit() {
        assert_eq!(inline_intent("", true), InlineApply::Edit);
        assert_eq!(inline_intent("", false), InlineApply::Answer);
    }

    #[test]
    fn test_inline_intent_delete_is_edit() {
        assert_eq!(inline_intent("удали это", true), InlineApply::Edit);
    }

    #[test]
    fn test_is_pure_deletion() {
        for p in [
            "удали",
            "Удали",
            "удали выделенный текст",
            "удали выделение",
            "убери это",
            "сотри выделенный фрагмент",
            "delete",
            "delete this selected text",
            "remove this",
            "удали весь текст",
        ] {
            assert!(is_pure_deletion(p), "{p}");
        }
        for p in [
            "удали лишние пробелы",
            "удали последний абзац",
            "перефразируй",
            "сократи",
            "remove duplicates",
            "удали все ссылки",
        ] {
            assert!(!is_pure_deletion(p), "{p}");
        }
    }
}
