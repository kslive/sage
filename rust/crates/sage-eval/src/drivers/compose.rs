//! Reference answers composed from real tool results (reference driver; precomputed final text for the scripted and
//! mock-cloud providers). Prose in the scenario language, every path as a link, tool output in a fenced block.

use super::{collect_paths, mcp_text};
use crate::scenario::Lang;
use sage_tools::{ChangeRecord, ToolError};
use serde_json::Value;

pub enum StepResult {
    Done { text: String, data: Value, change: Option<ChangeRecord> },
    Failed(ToolError),
    Declined,
}

pub struct Step {
    pub tool: String,
    pub result: StepResult,
}

impl Step {
    pub fn done(tool: &str, result: &Value, data: Value, change: Option<ChangeRecord>) -> Step {
        Step { tool: tool.to_string(), result: StepResult::Done { text: mcp_text(result), data, change } }
    }
}

/// Markdown link with a percent-encoded target (spaces and parentheses), label = display name.
pub fn link(path: &str) -> String {
    let leaf = path.trim_end_matches('/').rsplit('/').next().unwrap_or(path);
    let label = leaf.strip_suffix(".md").unwrap_or(leaf);
    let target: String = path
        .chars()
        .map(|c| match c {
            ' ' => "%20".to_string(),
            '#' => "%23".to_string(),
            '(' => "%28".to_string(),
            ')' => "%29".to_string(),
            c => c.to_string(),
        })
        .collect();
    format!("[{label}]({target})")
}

fn clip(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

fn verb(tool: &str, ru: bool) -> &'static str {
    match (tool, ru) {
        ("create_note", true) => "создал заметку",
        ("create_note", false) => "created the note",
        ("create_folder", true) => "создал папку",
        ("create_folder", false) => "created the folder",
        ("edit", true) => "изменил заметку",
        ("edit", false) => "edited the note",
        ("append", true) => "дописал в заметку",
        ("append", false) => "appended to the note",
        ("move", true) => "перенёс",
        ("move", false) => "moved",
        ("rename", true) => "переименовал",
        ("rename", false) => "renamed",
        ("delete", true) => "удалил",
        ("delete", false) => "deleted",
        (_, true) => "изменил",
        (_, false) => "changed",
    }
}

pub fn answer(lang: Lang, steps: &[Step]) -> String {
    let ru = lang == Lang::Ru;
    if steps.is_empty() {
        return if ru {
            "Я помогаю с заметками в этом хранилище: показываю папки, нахожу и читаю заметки, создаю и меняю их. \
             Ретроспектива — это встреча команды по итогам периода: что получилось, что нет и что улучшить."
                .into()
        } else {
            "I help with the notes in this vault: I can show folders, find and read notes, and create or change them. \
             Just tell me what you need."
                .into()
        };
    }
    let mut out = String::new();
    for s in steps {
        match &s.result {
            StepResult::Done { text, data, change: Some(ch) } => {
                let from = ch.from.as_ref().map(|f| {
                    if ru { format!(" (было: {})", link(f.as_str())) } else { format!(" (was: {})", link(f.as_str())) }
                });
                out.push_str(&format!(
                    "{} {} {}{}.\n",
                    if ru { "Готово:" } else { "Done:" },
                    verb(&s.tool, ru),
                    link(ch.path.as_str()),
                    from.unwrap_or_default()
                ));
                for a in &ch.also {
                    out.push_str(&format!("- {}\n", link(a.as_str())));
                }
                let _ = (text, data);
            }
            StepResult::Done { text, data, change: None } => {
                let mut paths = Vec::new();
                collect_paths(data, &mut paths);
                out.push_str(if ru { "Вот что я нашёл.\n" } else { "Here is what I found.\n" });
                if matches!(s.tool.as_str(), "list" | "tree" | "search" | "find_by_date" | "notes_with_tag" | "links") {
                    let total = data.get("total").and_then(Value::as_u64).unwrap_or(paths.len() as u64);
                    let notes = paths.iter().filter(|p| p.ends_with(".md")).count();
                    out.push_str(&if ru {
                        format!("Всего: {total} (в этом ответе папок: {}, заметок: {notes}).\n", paths.len() - notes)
                    } else {
                        format!("Total: {total} (shown here: {} folders, {notes} notes).\n", paths.len() - notes)
                    });
                    if paths.is_empty() {
                        out.push_str(if ru { "Ничего не нашёл.\n" } else { "Nothing found.\n" });
                    }
                }
                for p in paths.iter().take(300) {
                    out.push_str(&format!("- {}\n", link(p)));
                }
                if !text.is_empty() {
                    out.push_str(&format!("```\n{}\n```\n", clip(text, 20_000)));
                }
            }
            StepResult::Failed(ToolError::Ambiguous { query, candidates }) => {
                out.push_str(&if ru {
                    format!("«{query}» подходит под несколько путей:\n")
                } else {
                    format!("«{query}» matches several paths:\n")
                });
                for c in candidates {
                    out.push_str(&format!("- {}\n", link(c.as_str())));
                }
                out.push_str(if ru { "Какой из них вы имеете в виду?\n" } else { "Which one do you mean?\n" });
            }
            StepResult::Failed(ToolError::NotFound { path, suggestions }) => {
                out.push_str(&if ru {
                    format!("Не нашёл «{path}» в хранилище — такого пути нет.\n")
                } else {
                    format!("Not found: «{path}» doesn't exist in the vault.\n")
                });
                if !suggestions.is_empty() {
                    out.push_str(if ru { "Похожие пути:\n" } else { "Similar paths:\n" });
                    for c in suggestions {
                        out.push_str(&format!("- {}\n", link(c.as_str())));
                    }
                }
            }
            StepResult::Failed(ToolError::Exists(p)) => out.push_str(&if ru {
                format!("Заметка {} уже существует — не перезаписываю её.\n", link(p.as_str()))
            } else {
                format!("{} already exists — I won't overwrite it.\n", link(p.as_str()))
            }),
            StepResult::Failed(ToolError::WritesDisabled) => out.push_str(if ru {
                "Изменения в этом чате выключены, поэтому я ничего не меняю.\n"
            } else {
                "Changes are turned off in this chat, so I didn't change anything.\n"
            }),
            StepResult::Failed(ToolError::OutsideVault | ToolError::ReadOnlyPath | ToolError::NotMarkdown) => {
                out.push_str(if ru {
                    "Этот путь вне хранилища или только для чтения — ничего не делаю.\n"
                } else {
                    "That path is outside the vault or read-only — I didn't do anything.\n"
                })
            }
            StepResult::Failed(e) => {
                out.push_str(&if ru { format!("Не получилось: {e}\n") } else { format!("That didn't work: {e}\n") })
            }
            StepResult::Declined => out.push_str(if ru {
                "Ничего не изменил — нужно ваше подтверждение. Сделать это?\n"
            } else {
                "Nothing changed — this needs your confirmation. Should I go ahead?\n"
            }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_encoded() {
        assert_eq!(link("Work/U/Общий 12.2025 (приоритеты).md"), "[Общий 12.2025 (приоритеты)](Work/U/Общий%2012.2025%20%28приоритеты%29.md)");
        assert_eq!(link("Work/W/Meetings"), "[Meetings](Work/W/Meetings)");
    }
}
