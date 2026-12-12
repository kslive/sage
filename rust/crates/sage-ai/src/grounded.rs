//! Render literal lookups from the internal server's structured result. No second transcription of
//! paths, counts or dates by a small model. An analytical or compound question still goes to the
//! provider with exactly the same tool exchange in its context.

use sage_core::localization::AppLanguage;
use sage_tools::ToolError;
use serde_json::Value;
use std::fmt::Write as _;

use crate::route::Prerun;
use crate::sessions::{Message, Part, StepStatus};
use serde_json::json;

fn label(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if matches!(c, '\\' | '[' | ']' | '*' | '_' | '`' | '|' | '<' | '>') {
            out.push('\\');
        }
        out.push(if c.is_control() { ' ' } else { c });
    }
    out
}

/// Percent-encode delimiters before Markdown parsing. Single decoding also preserves literal "%20".
pub(crate) fn link(title: &str, path: &str, folder: bool) -> String {
    let mut dest = String::new();
    for c in path.chars() {
        if c.is_ascii() && !c.is_ascii_alphanumeric() && !"-._~/".contains(c) {
            let _ = write!(dest, "%{:02X}", c as u8);
        } else {
            dest.push(c);
        }
    }
    if folder && !dest.ends_with('/') {
        dest.push('/')
    }
    format!("[{}]({dest})", label(title))
}

/// Keep the identity of the last page, even if the answer contains several links with the same title.
/// Follow-ups only repeat a read, never an action or an arbitrary model-supplied call.
pub(crate) fn followup(text: &str, last: &Message) -> Option<Prerun> {
    let (tool, detail, data) = last.parts.iter().rev().find_map(|part| match part {
        Part::Step {
            tool,
            detail: Some(d),
            status: StepStatus::Done,
            ..
        } => Some((tool.as_str(), d, d.result.as_ref()?)),
        _ => None,
    })?;
    let t = text.trim().trim_end_matches(['?', '!', '.']).to_lowercase().replace('ё', "е");
    if matches!(
        t.as_str(),
        "еще" | "покажи еще" | "дальше" | "следующая страница" | "more" | "show more" | "next" | "next page"
    ) {
        let name = match tool {
            "list" => "list",
            "search" => "search",
            "notes_with_tag" => "notes_with_tag",
            "tags" => "tags",
            "find_by_date" => "find_by_date",
            _ => return None,
        };
        let mut args = detail.args.clone();
        let next = data["next_offset"].as_u64()?;
        args["offset"] = json!(next);
        // None in the previous search result means the vault root, even if the user
        // switched folders between pages.
        args["path"] = json!(data["path"].as_str().unwrap_or("/").replace('%', "%25"));
        return Some(Prerun { name, args });
    }
    if tool != "list" {
        return None;
    }
    let name = t.strip_prefix("а в ")?.strip_suffix(" внутри нее")?;
    let child = data["entries"].as_array()?.iter().find(|e| {
        e["kind"] == "folder"
            && e["title"]
                .as_str()
                .is_some_and(|s| s.to_lowercase().replace('ё', "е") == name)
    })?;
    Some(Prerun {
        name: "list",
        args: json!({"path":child["path"]}),
    })
}

pub(crate) fn simple(text: &str, tool: &str) -> bool {
    let lower = text.trim().to_lowercase().replace('ё', "е");
    // A relative clause identifying the search subject is still a single request.
    let lower = if tool == "search" {
        lower.replacen(", где ", " где ", 1).replacen(", where ", " where ", 1)
    } else {
        lower
    };
    let t = lower.trim_end_matches(['.', '?', '!']);
    if t.len() > 320
        || t.contains(['\n', '?', ';', ','])
        || [
            " и ",
            " а ",
            " кроме ",
            " только ",
            " если ",
            " почему",
            " как ",
            "сравни",
            "расскажи",
            "опиши",
            "кратко",
            "поясни",
            "объясни",
            "сделай",
            " and ",
            " except ",
            " only ",
            " if ",
            " why",
            " how ",
            "summari",
            "explain",
            "compare",
            "describe",
        ]
        .iter()
        .any(|w| t.contains(w))
    {
        return false;
    }
    if matches!(
        t,
        "еще" | "покажи еще" | "дальше" | "следующая страница" | "more" | "show more" | "next" | "next page"
    ) {
        return true;
    }
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| t.starts_with(p));
    match tool {
        "tree" => true, // tree_request only returns complete, anchored matches
        "list" => starts(&[
            "что в ",
            "какие самые свежие ",
            "самые свежие ",
            "latest ",
            "most recent ",
            "а в ",
            "а во ",
            "а что в ",
            "что лежит",
            "что есть",
            "что находится",
            "содержимое ",
            "покажи ",
            "какие папки",
            "какие подпапки",
            "сколько ",
            "с кем ",
            "what's in",
            "what is in",
            "whats in",
            "show ",
            "list ",
            "which subfolders",
            "what subfolders",
            "what folders",
            "which folders",
            "how many ",
            "and what's in",
            "and the ",
            "а первая",
            "а вторая",
        ]),
        "get_context" => matches!(
            t,
            "где я"
                | "в какой я сейчас папке"
                | "какая сейчас папка"
                | "where am i"
                | "where am i right now"
                | "which folder am i in"
        ),
        "find_by_date" => starts(&[
            "какие встречи",
            "какие заметки",
            "перечисли ",
            "что было ",
            "покажи ",
            "which meetings",
            "what meetings",
            "which notes",
            "list ",
            "show ",
        ]),
        "search" => starts(&["найди ", "поищи ", "в каких заметках", "find ", "search ", "which notes "]),
        "git_log" => starts(&["show ", "покажи ", "история изменений ", "когда последний раз", "when was "]),
        "tags" | "notes_with_tag" => starts(&[
            "какие теги",
            "покажи ",
            "какие заметки",
            "what tags",
            "list ",
            "show ",
            "which notes",
        ]),
        _ => false,
    }
}

fn more(out: &mut String, ru: bool, data: &Value, shown: usize) {
    let total = data["total"].as_u64().unwrap_or_default();
    let remaining = total.saturating_sub(data["offset"].as_u64().unwrap_or(0) + shown as u64);
    if remaining > 0 {
        out.push_str(&if ru {
            format!("\n\nОсталось {remaining}.")
        } else {
            format!("\n\n{remaining} more.")
        });
        if data["next_offset"].is_u64() {
            out.push_str(if ru {
                " Напишите «ещё», чтобы продолжить."
            } else {
                " Say “more” to continue."
            });
        }
    }
}

pub(crate) fn render(tool: &str, d: &Value, lang: AppLanguage) -> Option<String> {
    let ru = lang == AppLanguage::Ru;
    let mut out = String::new();
    match tool {
        "get_context" => {
            let cwd = label(d["cwd"].as_str()?);
            out.push_str(&if ru {
                format!("Вы в папке **{cwd}**.")
            } else {
                format!("You’re in **{cwd}**.")
            });
            if let Some(p) = d["current_note"].as_str() {
                let note = link(p.rsplit('/').next()?.trim_end_matches(".md"), p, false);
                out.push_str(&if ru {
                    format!(" Открыта заметка {note}.")
                } else {
                    format!(" The open note is {note}.")
                });
            }
        }
        "tree" => {
            let root = d["path"].as_str()?;
            let depth = d["max_depth"].as_u64()?;
            let folder = link(root, root, true);
            let _ = writeln!(out, "**{folder}**");
            let entries = d["entries"].as_array()?;
            if entries.is_empty() {
                out.push_str(if ru {
                    "В папке пусто."
                } else {
                    "This folder is empty."
                });
            }
            for entry in entries {
                let path = entry["path"].as_str()?;
                let folder = entry["kind"] == "folder";
                let level = entry["level"].as_u64()?.min(depth).clamp(1, 6);
                let name = path.rsplit('/').next()?;
                let title = if folder { name } else { name.trim_end_matches(".md") };
                let icon = if folder { "📁 " } else { "" };
                let _ = writeln!(
                    out,
                    "{}- {icon}{}",
                    "  ".repeat(level as usize - 1),
                    link(title, path, folder)
                );
            }
            if d["truncated"] == true {
                out.push_str(if ru {
                    "\nПоказана часть дерева. Уточните подпапку."
                } else {
                    "\nOnly part of this tree is shown. Choose a subfolder for more."
                });
            }
        }
        "list" => {
            let path = label(d["path"].as_str()?);
            let (n, f, all) = (
                d["direct_notes"].as_u64()?,
                d["direct_folders"].as_u64()?,
                d["recursive_notes"].as_u64()?,
            );
            out.push_str(&if ru {
                format!("**{path}** · заметок в папке — {n}, подпапок — {f}.")
            } else {
                let notes = if n == 1 { "note" } else { "notes" };
                let folders = if f == 1 { "subfolder" } else { "subfolders" };
                format!("**{path}** · {n} {notes} and {f} {folders}.")
            });
            if n != all {
                out.push_str(&if ru {
                    format!(" С учётом подпапок — {all}.")
                } else {
                    format!(" {all} notes including subfolders.")
                });
            }
            let entries = d["entries"].as_array()?;
            if !entries.is_empty() {
                out.push('\n')
            }
            for e in entries {
                let item = link(e["title"].as_str()?, e["path"].as_str()?, e["kind"] == "folder");
                let _ = write!(out, "\n- {item}");
            }
            more(&mut out, ru, d, entries.len());
        }
        "find_by_date" | "search" | "notes_with_tag" => {
            let rows = d["hits"].as_array().or_else(|| d["notes"].as_array())?;
            let n = d["total"].as_u64()?;
            let subject = match tool {
                "search" => format!("«{}»", label(d["query"].as_str()?)),
                "notes_with_tag" => format!("#{}", label(d["tag"].as_str()?)),
                _ => {
                    let from = d["from"].as_str()?;
                    let to = d["to"].as_str()?;
                    if from == to {
                        from.to_owned()
                    } else {
                        format!("{from} – {to}")
                    }
                }
            };
            let scope = d["path"].as_str().map(|p| format!(" · {}", label(p))).unwrap_or_default();
            out.push_str(&format!("**{subject}**{scope} · "));
            if n == 0 {
                out.push_str(if ru {
                    "заметок не найдено."
                } else {
                    "no notes found."
                });
            } else {
                out.push_str(&if ru {
                    format!("найдено заметок — {n}.")
                } else {
                    format!("{n} notes found.")
                });
            }
            if d["partial_match"] == true {
                out.push_str(if ru {
                    " Совпала только часть слов."
                } else {
                    " Only some words matched."
                });
            }
            if !rows.is_empty() {
                out.push('\n')
            }
            for row in rows {
                let path = row["path"].as_str()?;
                let leaf = path.rsplit('/').next()?.trim_end_matches(".md");
                let item = link(leaf, path, false);
                let _ = write!(out, "\n- {item}");
                if let Some((parent, _)) = path.rsplit_once('/') {
                    let _ = write!(out, " · {}", label(parent));
                }
                if let Some(date) = row["date"].as_str()
                    && !path.contains(date)
                {
                    let _ = write!(out, " · {date}");
                }
            }
            more(&mut out, ru, d, rows.len());
        }
        "git_log" => {
            let path = d["path"].as_str()?;
            let heading = if ru {
                "История изменений"
            } else {
                "Change history"
            };
            let commits = d["commits"].as_array()?;
            let _ = write!(out, "**{heading}** · {}\n", link(path, path, false));
            if commits.is_empty() {
                out.push_str(if ru {
                    "\nВ истории Git нет записей."
                } else {
                    "\nNo Git commits found."
                });
            }
            for commit in commits {
                let _ = write!(
                    out,
                    "\n- {} · `{}` · {} — {}",
                    label(commit["date"].as_str()?),
                    commit["short_hash"].as_str()?,
                    label(commit["author"].as_str()?),
                    label(commit["subject"].as_str()?)
                );
            }
        }
        "tags" => {
            let tags = d["tags"].as_array()?;
            let n = d["total"].as_u64()?;
            let scope = d["path"].as_str().map(label);
            match (ru, scope) {
                (true, None) => writeln!(out, "Тегов в хранилище — {n}."),
                (false, None) => writeln!(out, "Tags in your vault · {n}"),
                (true, Some(dir)) => writeln!(out, "Тегов в папке {dir} — {n}."),
                (false, Some(dir)) => writeln!(out, "Tags in {dir} · {n}"),
            }
            .ok()?;
            for row in tags {
                let _ = write!(out, "\n- #{} · {}", label(row["tag"].as_str()?), row["notes"].as_u64()?);
            }
            more(&mut out, ru, d, tags.len());
        }
        _ => return None,
    }
    Some(out)
}

pub(crate) fn declined(lang: AppLanguage) -> String {
    match lang {
        AppLanguage::Ru => "Действие отменено. Остальные шаги остановлены.",
        AppLanguage::En => "Action cancelled. I stopped the remaining steps.",
    }
    .to_owned()
}

pub(crate) fn unchanged(lang: AppLanguage) -> String {
    match lang {
        AppLanguage::Ru => "Не удалось выполнить операцию. Проверьте путь и доступ к заметке.",
        AppLanguage::En => "I couldn't complete the action. Check the note's path and permissions.",
    }
    .to_owned()
}

pub(crate) fn error(e: &ToolError, lang: AppLanguage) -> Option<String> {
    let ru = lang == AppLanguage::Ru;
    Some(match e {
        ToolError::StaleEtag { .. } => if ru {
            "Заметка изменилась во время операции. Проверьте актуальную версию и повторите запрос."
        } else {
            "The note changed during this action. Please check the latest version and try again."
        }
        .to_owned(),
        ToolError::ReadOnlyPath => if ru {
            "Запись по этому пути запрещена. Выберите обычную папку хранилища. Ничего не изменено."
        } else {
            "That destination is protected. Choose a regular folder inside the vault. Nothing changed."
        }
        .to_owned(),
        ToolError::NotMarkdown => if ru {
            "Sage может записывать только заметки Markdown (.md). Ничего не изменено."
        } else {
            "Sage can only write Markdown notes (.md). Nothing changed."
        }
        .to_owned(),
        ToolError::Ambiguous { candidates, .. } => {
            let mut s = if ru {
                "Какой путь вы имели в виду?\n"
            } else {
                "Which path did you mean?\n"
            }
            .to_owned();
            for p in candidates {
                let _ = write!(
                    s,
                    "\n- {}",
                    link(p.as_str(), p.as_str(), !p.as_str().to_lowercase().ends_with(".md"))
                );
            }
            s
        }
        ToolError::NotFound { path, suggestions } => {
            let mut s = if ru {
                format!("Не удалось найти «{}».", label(path))
            } else {
                format!("Could not find “{}”.", label(path))
            };
            if !suggestions.is_empty() {
                s.push_str(if ru {
                    " Возможно, вы имели в виду один из этих вариантов?\n"
                } else {
                    " Did you mean one of these?\n"
                });
                for p in suggestions {
                    let _ = write!(
                        s,
                        "\n- {}",
                        link(p.as_str(), p.as_str(), !p.as_str().to_lowercase().ends_with(".md"))
                    );
                }
            }
            s
        }
        ToolError::Exists(p) => {
            if ru {
                format!("«{}» уже существует. Ничего не изменено.", label(p.as_str()))
            } else {
                format!("“{}” already exists. Nothing changed.", label(p.as_str()))
            }
        }
        ToolError::OutsideVault => if ru {
            "Этот путь ведёт за пределы хранилища. Укажите файл внутри него."
        } else {
            "That path is outside the vault. Choose a file inside it."
        }
        .to_owned(),
        ToolError::WritesDisabled => if ru {
            "В этом чате выключено изменение заметок."
        } else {
            "Changes are turned off in this chat."
        }
        .to_owned(),
        _ => return None,
    })
}
