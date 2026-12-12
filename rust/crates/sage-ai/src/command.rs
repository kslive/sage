//! Single, fully specified actions in a local chat. Operate on *literal* text only. If
//! the request calls for composing, inferring, or sequencing, the model plans the turn.
use crate::{grounded, literal::unquote, route::Prerun};
use regex::Regex;
use sage_core::localization::AppLanguage;
use sage_tools::{ToolCtx, ToolError, resolve_folder, resolve_note};
use serde_json::{Value, json};
use std::sync::LazyLock;

const QUOTED: &str = r#"(?:«[^»]+»|"[^"]+"|“[^”]+”|`[^`]+`)"#;
const ATOM: &str = r"[\p{L}\p{N}._@+-]+";
fn command(pattern: &str) -> Regex {
    let name = format!("(?:{QUOTED}|{ATOM})");
    let path = format!("(?:{QUOTED}|[\\p{{L}}\\p{{N}}._/@+-]+)");
    Regex::new(&format!(
        r"(?i)^{}[.!]?$",
        pattern.replace("<Q>", QUOTED).replace("<N>", &name).replace("<P>", &path)
    ))
    .unwrap()
}

/// Names passed here are *one* new component. Never let a quoted title create a nested path.
fn leaf(s: &str) -> Option<&str> {
    let s = unquote(s).trim();
    (!s.is_empty() && !s.starts_with('.') && !s.contains(['/', '\\', '%', '\0'])).then_some(s)
}

fn create_path(ctx: &ToolCtx<'_>, parent: Option<&str>, name: &str) -> Result<String, ToolError> {
    let dir = match parent {
        Some(dir) => resolve_folder(ctx, unquote(dir))?,
        None => ctx.cwd.clone(),
    };
    let path = dir.join(name).map_err(|_| ToolError::ReadOnlyPath)?;
    // A name in the root must not be interpreted as relative to the open folder.
    let encoded = path.as_str().replace('%', "%25");
    Ok(if dir.is_root() { format!("/{encoded}") } else { encoded })
}

/// A provider may shorten a forbidden destination to its basename and retry in the
/// current folder. Check a leading, explicit file destination before handing it off.
/// Don't scan the body of a note, which may itself describe hidden files.
pub(crate) fn blocked_destination(user: &str, ctx: &ToolCtx<'_>) -> Option<ToolError> {
    let user = user.trim_start();
    let first = user.split_whitespace().next()?.to_lowercase();
    if !matches!(
        first.as_str(),
        "запиши" | "напиши" | "допиши" | "сохрани" | "создай" | "write" | "append" | "save" | "create"
    ) {
        return None;
    }
    static TARGET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"(?i)^(?:(?:запиши|напиши|допиши|сохрани) в (?:файл |заметку )?|создай (?:файл|заметку) |(?:write|save|append) (?:to|into|in) (?:the )?(?:file |note )?|create (?:a )?(?:note|file) )(?<path>{QUOTED}|[^\s,:;!?]+)"
        )).unwrap()
    });
    let m = TARGET.captures(user)?;
    let raw = unquote(&m["path"]);
    if !raw.contains(['/', '\\', '.', '%', '~']) {
        return None;
    }
    match sage_tools::resolve_new(ctx, raw, true, false) {
        Err(e @ (ToolError::ReadOnlyPath | ToolError::OutsideVault | ToolError::NotMarkdown)) => Some(e),
        _ => None,
    }
}

pub(crate) fn action(user: &str, ctx: &ToolCtx<'_>) -> Option<Result<Prerun, ToolError>> {
    if user.len() > 8192 || user.contains(['\n', '\r']) {
        return None;
    }
    let user = user.trim();
    // Compiling write grammars on a greeting or a folder question delays the first token,
    // especially on a cold launch. Only initialise these patterns for an imperative.
    let first = user.split_whitespace().next()?.to_lowercase();
    if !matches!(
        first.as_str(),
        "добавь"
            | "допиши"
            | "append"
            | "add"
            | "создай"
            | "create"
            | "переименуй"
            | "rename"
            | "удали"
            | "сотри"
            | "delete"
            | "remove"
    ) {
        return None;
    }
    static APPEND: LazyLock<Regex> = LazyLock::new(|| {
        command(
            r#"(?:добавь в конец этой заметки(?: строку| текст)?|допиши в конец этой заметки|append(?: the line)? to (?:the )?(?:current|open|this) note|append to this note)\s*:?\s+(?<value><Q>)"#,
        )
    });
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        command(
            r#"(?:добавь тег|add (?:the )?tag) #?(?<tag>[\w/-]+) (?:к заметке|в заметку|to (?:the )?note) (?<path><Q>|[^«»";?!]+?\.md)"#,
        )
    });
    static FOLDER: LazyLock<Regex> = LazyLock::new(|| {
        command(
            r#"(?:создай папку|create (?:a )?folder(?: called)?) (?<name><N>)(?: (?:внутри|в папке|в|inside|in) (?<dir><P>))?"#,
        )
    });
    static NOTE: LazyLock<Regex> = LazyLock::new(|| {
        command(concat!(
            r#"(?:создай|create)(?: здесь| тут| here| (?:в папке|в|in folder|in) (?<pre><P>))? "#,
            r#"(?:(?:заметку|(?:a )?note(?: called| named)?) (?<name><Q>)|"#,
            r#"(?:заметку под названием|(?:a )?note (?:called|named)) (?<plain>[\p{L}\p{N} _@+-]{1,120}?))"#,
            r#"(?: здесь| here| (?:в папке|в|in folder|in) (?<post><P>))? "#,
            r#"(?<kind>с текстом|со списком|with (?:the )?text|with (?:a )?list|with (?<count>\d+|one|two|three|four|five|six|seven|eight|nine|ten) items?)"#,
            r#"(?:\s*:\s*(?<literal>.+)| (?<quoted><Q>))"#
        ))
    });
    static RENAME: LazyLock<Regex> = LazyLock::new(|| {
        command(r#"(?:переименуй|rename(?: the)?) (?<kind>заметку|папку|note|folder) (?<source><P>) (?:в|to) (?<name><N>)"#)
    });
    static DELETE_NAME: LazyLock<Regex> = LazyLock::new(|| {
        command(r#"(?:удали|сотри|delete|remove) (?:заметку|файл|(?:the )?note|(?:the )?file) (?<source><N>)"#)
    });
    static HERE: LazyLock<Regex> = LazyLock::new(|| {
        command(
            r#"(?:удали|delete)(?: заметку| note)? (?<source><N>) (?:в этой папке|из этой папки|in this folder|from this folder)"#,
        )
    });
    if let Some(m) = APPEND.captures(user) {
        let path = ctx.current_note.as_ref()?.as_str().replace('%', "%25");
        let text = unquote(&m["value"]);
        if text.trim().is_empty() {
            return None;
        }
        return Some(Ok(Prerun {
            name: "append",
            args: json!({"path":path,"content":text}),
        }));
    }
    if let Some(m) = TAG.captures(user) {
        return Some(Ok(Prerun {
            name: "add_tag",
            args: json!({"path":unquote(&m["path"]),"tag":&m["tag"]}),
        }));
    }
    if let Some(m) = FOLDER.captures(user.trim_end_matches('.')) {
        let name = leaf(&m["name"])?;
        let parent = m.name("dir").map(|d| d.as_str());
        return Some(create_path(ctx, parent, name).map(|p| Prerun {
            name: "create_folder",
            args: json!({"path":p}),
        }));
    }
    if let Some(m) = NOTE.captures(user) {
        if m.name("pre").is_some() && m.name("post").is_some() {
            return None;
        }
        let parent = m.name("pre").or_else(|| m.name("post")).map(|d| d.as_str());
        let name = leaf(m.name("name").or_else(|| m.name("plain"))?.as_str())?;
        let text = unquote(m.name("literal").or_else(|| m.name("quoted"))?.as_str().trim());
        if text.is_empty() {
            return None;
        }
        let kind = m["kind"].to_lowercase();
        let body = if kind.contains("списк") || kind.contains("list") || m.name("count").is_some() {
            let items = text.trim_end_matches('.').split(',').map(str::trim).collect::<Vec<_>>();
            if items.iter().any(|x| x.is_empty()) {
                return None;
            }
            if let Some(n) = m.name("count") {
                let words = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"];
                let count = n
                    .as_str()
                    .parse::<usize>()
                    .ok()
                    .or_else(|| words.iter().position(|w| w.eq_ignore_ascii_case(n.as_str())).map(|i| i + 1))?;
                if count != items.len() {
                    return None;
                }
            }
            items.iter().map(|x| format!("- {x}\n")).collect::<String>()
        } else {
            format!("{text}\n")
        };
        return Some(create_path(ctx, parent, name).map(|p| Prerun {
            name: "create_note",
            args: json!({"path":p,"content":body}),
        }));
    }
    if let Some(m) = RENAME.captures(user.trim_end_matches('.')) {
        let name = leaf(&m["name"])?;
        let source = unquote(&m["source"]);
        let path = match m["kind"].to_lowercase().as_str() {
            "папку" | "folder" => resolve_folder(ctx, source),
            _ => resolve_note(ctx, source),
        };
        return Some(path.map(|p| Prerun {
            name: "rename",
            args: json!({"path":p.as_str().replace('%',"%25"),"new_name":name}),
        }));
    }
    if let Some(m) = DELETE_NAME.captures(user.trim_end_matches('.')) {
        let name = leaf(&m["source"])?;
        return Some(resolve_note(ctx, name).map(|p| Prerun {
            name: "delete",
            args: json!({"paths":[p.as_str().replace('%',"%25")]}),
        }));
    }
    if let Some(m) = HERE.captures(user.trim_end_matches('.')) {
        let name = leaf(&m["source"])?;
        let dir = ctx.cwd.as_str().replace('%', "%25");
        let full = if dir.is_empty() {
            format!("/{name}")
        } else {
            format!("/{dir}/{name}")
        };
        return Some(resolve_note(ctx, &full).map(|p| Prerun {
            name: "delete",
            args: json!({"paths":[p.as_str().replace('%',"%25")]}),
        }));
    }
    None
}

pub(crate) fn receipt(name: &str, data: &Value, lang: AppLanguage) -> Option<String> {
    let ru = lang == AppLanguage::Ru;
    if name == "move" {
        return crate::transfer::receipt(data, lang);
    }
    if name == "delete" {
        let n = data["deleted"].as_array()?.len();
        return Some(if ru {
            format!("В Корзину перемещено объектов — {n}.")
        } else {
            format!("Moved {n} item(s) to the Trash.")
        });
    }
    let path = data["path"].as_str()?;
    let folder = name == "create_folder" || data["kind"] == "folder";
    let link = grounded::link(path, path, folder);
    if data["changed"] == false {
        return Some(if ru {
            format!("В {link} всё уже так. Ничего не изменено.")
        } else {
            format!("{link} already matches. Nothing changed.")
        });
    }
    let (a, b) = match name {
        "rename" => ("Новое имя", "Renamed to"),
        "append" => ("Добавил текст в конец заметки", "Appended the text to"),
        "add_tag" => ("Добавил тег в заметку", "Added the tag to"),
        "create_note" => ("Создана заметка", "Created the note"),
        "create_folder" => ("Создана папка", "Created the folder"),
        _ => return None,
    };
    Some(format!("{} {link}.", if ru { a } else { b }))
}
