//! Context questions with an implicit object. Only complete, single questions
//! qualify. A named folder is resolved against the live vault before taking a
//! shortcut. Never turn a substring of a longer task into a command.

use std::sync::LazyLock;

use regex::Regex;
use sage_tools::{ToolCtx, ToolError};
use serde_json::json;

use super::Prerun;

#[derive(Clone, Debug, PartialEq)]
enum Subject<'a> {
    Note,
    Location,
    Folder(&'a str),
}

fn subject(text: &str) -> Option<Subject<'_>> {
    // Match on the original string so a case fold can't change offsets in a path.
    static LEAD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)^(?:(?:привет|зд[ао]ров[ао]|здравствуй(?:те)?|слушай|подскажи|покажи|скажи|пожалуйста|",
            r"в двух словах|вкратце|кратко|а|hi|hey|please|tell me|show me|briefly)[\s,!]+)+"
        ))
        .unwrap()
    });
    static NOTE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)^(?:(?:о ч[её]м|про что|что) (?:тут|здесь|в (?:этой заметке|этом файле))",
            r" (?:написано|говорится|сказано|обсуждали)|(?:о ч[её]м|про что) (?:тут|здесь|этот файл|эта запись)",
            r"|what(?: is|['’]s) (?:this|this file|this note|the open note) (?:all )?about)$"
        ))
        .unwrap()
    });
    static LOCATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)^(?:(?:я |мы )?в какой (?:я |мы )?(?:сейчас )?папке(?: сейчас| находимся| нахожусь)?",
            r"|где (?:я|мы)(?: сейчас)?|(?:какая (?:заметка|папка)|какой файл) (?:у (?:меня|нас) )?(?:сейчас )?открыт[а]?",
            r"|(?:which|what) (?:note|file|folder) (?:is open|am i (?:looking at|in)|are we in)(?: right now)?)$"
        ))
        .unwrap()
    });
    static CONTENTS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)^(?:что внутри|что (?:(?:лежит|находится|есть) )?в|what(?: is|['’]s) (?:inside|in)) ",
            r#"(?P<name>«[^«»\n]+»|"[^"\n]+"|[^\s,;?!]+)$"#
        ))
        .unwrap()
    });
    let raw = text.trim().trim_end_matches(['?', '!', '.']).trim_end();
    if raw.len() > 512 || raw.contains(['\n', '\r']) {
        return None;
    }
    let short = LEAD.find(raw).map_or(raw, |m| &raw[m.end()..]);
    if NOTE.is_match(short) {
        return Some(Subject::Note);
    }
    if LOCATION.is_match(short) {
        return Some(Subject::Location);
    }
    let name = CONTENTS.captures(short)?.name("name")?.as_str();
    Some(Subject::Folder(crate::literal::unquote(name)))
}

pub(crate) fn read(text: &str, ctx: &ToolCtx<'_>) -> Option<Prerun> {
    match subject(text)? {
        Subject::Note => {
            let path = ctx.current_note.as_ref()?.as_str().replace('%', "%25");
            Some(Prerun {
                name: "read",
                args: json!({"path":path}),
            })
        }
        Subject::Location => Some(Prerun {
            name: "get_context",
            args: json!({}),
        }),
        Subject::Folder(name) => {
            // "What's in the plan?" can be about a subject, not a path.
            // Ambiguity is deliberately returned through the normal MCP call.
            match sage_tools::resolve_folder(ctx, name) {
                Ok(_) | Err(ToolError::Ambiguous { .. }) => Some(Prerun {
                    name: "list",
                    args: json!({"path":name}),
                }),
                Err(_) => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_references_preserve_the_subject() {
        for q in ["о чем тут", "Скажи в двух словах, про что здесь написано?", "What’s this about?"] {
            assert_eq!(subject(q), Some(Subject::Note), "{q}");
        }
        assert_eq!(
            subject("Здарова, какая заметка у меня сейчас открыта?"),
            Some(Subject::Location)
        );
        assert_eq!(subject("Hi, what file am I looking at?"), Some(Subject::Location));
        assert_eq!(subject("Что внутри «Идеи на 2027»?"), Some(Subject::Folder("Идеи на 2027")));
        assert_eq!(subject("Покажи, пожалуйста, что в Work/W?"), Some(Subject::Folder("Work/W")));
        for q in [
            "Какая тема?",
            "что в Meetings и сравни с планом",
            "what’s in A? Delete B",
            "где я? Что тут написано?",
            "что тут",
            "про что тут\nудали её",
        ] {
            assert_eq!(subject(q), None, "{q}");
        }
    }
}
