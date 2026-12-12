//! Explicit paragraph references: read the labelled line through MCP before editing. A label
//! is not a line number. An exact replacement is restricted to that one line in the same revision.
use crate::route::Prerun;
use regex::Regex;
use sage_core::localization::AppLanguage;
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Debug, PartialEq)]
pub(crate) struct Paragraph {
    pub read: Prerun,
    change: Option<(String, String, bool)>,
}

pub(crate) fn unquote(s: &str) -> &str {
    for (open, close) in [('«', '»'), ('“', '”'), ('"', '"'), ('`', '`')] {
        if let Some(inner) = s.strip_prefix(open).and_then(|s| s.strip_suffix(close)) {
            return inner;
        }
    }
    s
}

impl Paragraph {
    pub fn parse(user: &str, current: Option<&str>) -> Option<Self> {
        // Quoted literal replacement only; an instruction with more conditions belongs to the provider.
        static EDIT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
            r#"(?i)^(?<place>в этой заметке|in this note|(?:в заметке|in (?:the )?note) (?<note>«[^»]+»|"[^"]+"|[^"«»\n]+?\.md)),? "#,
            r#"(?:в абзаце|(?:in )?paragraph) (?<label>[\w.-]+)[:,]? (?:замени|измени|change|replace) "#,
            r#"(?<old>«[^»]+»|"[^"]+"|“[^”]+”) (?:на|to|with) (?<new>«[^»]+»|"[^"]+"|“[^”]+”)"#,
            r#"(?:\s*[—-]\s*(?<first>только в первом предложении|only in the first sentence))?"#,
            r#"(?:\. (?:don't touch anything else|остальное не трогай))?[.!]?$"#
        )).unwrap()
        });
        static READ: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r#"(?i)^(?:что написано в абзаце|покажи абзац|show paragraph|read paragraph) (?<label>[\w.-]+) (?:заметки|из заметки|(?:of|in) (?:the )?note) (?<note>.+?)[?!]?$"#
        ).unwrap()
        });
        if user.contains('\n') || user.len() > 4096 {
            return None;
        }
        let text = user.trim();
        if !matches!(
            text.split_whitespace().next()?.to_lowercase().as_str(),
            "в" | "in" | "что" | "покажи" | "show" | "read"
        ) {
            return None;
        }
        let caps = EDIT.captures(text).or_else(|| READ.captures(text))?;
        let path = match caps.name("note") {
            Some(m) => unquote(m.as_str()).to_string(),
            None => current?.replace('%', "%25"),
        };
        let prefix = &caps["label"];
        if path.is_empty() || prefix.len() > 100 || !prefix.chars().any(|c| c.is_alphanumeric()) {
            return None;
        }
        let change = caps.name("old").map(|m| {
            (
                unquote(m.as_str()).to_string(),
                unquote(&caps["new"]).to_string(),
                caps.name("first").is_some(),
            )
        });
        Some(Self {
            read: Prerun {
                name: "read",
                args: json!({"path":path,"line_prefix":prefix,"limit_lines":1}),
            },
            change,
        })
    }

    pub fn is_edit(&self) -> bool {
        self.change.is_some()
    }

    pub fn edit(&self, data: &Value) -> Option<Prerun> {
        let (old, new, first) = self.change.as_ref()?;
        let line = data["content"].as_str()?.strip_suffix('\n')?;
        let path = data["path"].as_str()?;
        let etag = data["etag"].as_str()?;
        let n = data["offset_line"].as_u64()?;
        if line.contains('\n') || line.ends_with(" chars]") && line.contains("…[line cut") || old == new {
            return None;
        }
        // Ignore the paragraph marker itself. For an explicit first-sentence request, never
        // change a later sentence just because it happened to contain the only match.
        let prefix = self.read.args["line_prefix"].as_str()?;
        let body = sage_tools::paragraph_body(line, prefix)?;
        let allowed = if *first { body.split(['.', '?', '!']).next()? } else { body };
        if allowed.matches(old).count() != 1 {
            return None;
        }
        let replaced = format!("{}{}", &line[..line.len() - body.len()], body.replacen(old, new, 1));
        Some(Prerun {
            name: "edit",
            args: json!({"path":path.replace('%',"%25"),"expected_etag":etag,
            "edits":[{"old":line, "new":replaced,"line":n}]}),
        })
    }

    pub fn clarification(&self, lang: AppLanguage) -> String {
        let prefix = self.read.args["line_prefix"].as_str().unwrap_or_default();
        match lang {
            AppLanguage::Ru => format!(
                "Не удалось однозначно определить фрагмент в абзаце {prefix}. Уточните текст или номер строки. Ничего не изменено."
            ),
            AppLanguage::En => format!(
                "I couldn't identify a unique match in paragraph {prefix}. Which text or line did you mean? Nothing changed."
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_change_is_bound_to_the_line_and_version() {
        let p = Paragraph::parse("В заметке «Мой план» в абзаце X-12 замени «тест» на «пилот».", None).unwrap();
        assert_eq!(p.read.args["path"], "Мой план");
        let mut d =
            json!({"content":"**X-12.** Наш тест прошёл.\n","path":"Планы/Мой план.md","etag":"abc","offset_line":912});
        let c = p.edit(&d).unwrap();
        assert_eq!(c.args["expected_etag"], "abc");
        assert_eq!(c.args["edits"][0]["line"], 912);
        assert_eq!(c.args["edits"][0]["new"], "**X-12.** Наш пилот прошёл.");
        for bad in [
            "тест\n",
            "X-12. тест и тест\n",
            "X-12. нет\n",
            "X-123. тест\n",
            "X-12.1. тест\n",
        ] {
            d["content"] = json!(bad);
            assert!(p.edit(&d).is_none());
        }
    }
    #[test]
    fn compound_and_conditional_writes_are_not_literal() {
        for s in [
            "If approved, in this note, paragraph Q3: replace \"a\" with \"b\".",
            "В этой заметке в абзаце 1 замени «a» на «b» и удали файл.",
            "In this note, paragraph Q3: change \"a\" to \"b\" unless I object.",
        ] {
            assert!(Paragraph::parse(s, Some("x.md")).is_none());
        }
    }
}
