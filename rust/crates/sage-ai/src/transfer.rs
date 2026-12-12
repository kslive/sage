//! Parse only explicit move instructions. The internal MCP server owns writes, confirmation and undo.
//! In particular "all notes in X" is never a request to move X or its subfolders.
use crate::{grounded, literal::unquote, route::Prerun};
use regex::Regex;
use sage_core::localization::AppLanguage;
use sage_tools::{ToolCtx, ToolError, resolve_folder, resolve_note};
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Debug, PartialEq)]
pub(crate) struct Transfer<'a> {
    source: &'a str,
    parent: Option<&'a str>,
    dest: &'a str,
    all: bool,
    new: bool,
}

impl<'a> Transfer<'a> {
    pub fn parse(user: &'a str) -> Option<Self> {
        if !matches!(
            user.split_whitespace().next()?.to_lowercase().as_str(),
            "перенеси" | "перемести" | "move"
        ) {
            return None;
        }
        static COMMAND: LazyLock<Regex> = LazyLock::new(|| {
            // Bare fields are single path tokens, except for an explicit full .md name. This keeps
            // conditions, exclusions and requests to update links in the normal agent loop.
            let name = r#"(?:«[^»]+»|"[^"]+"|“[^”]+”|`[^`]+`|[\p{L}\p{N}._/@+-]+)"#;
            Regex::new(&format!(
                r#"(?ix)
                ^(?:перенеси|перемести|move)\s+
                (?:(?<all>все\s+заметки\s+из|all\s+notes\s+(?:from|in))\s+(?:(?:папки|the\s+folder|folder)\s+)?|
                  (?<note>заметку|(?:the\s+)?note)\s+)?
                (?<source>{name}|[^«»";,?!]+?\.md)
                (?:\s+(?:из|from)\s+(?:папки\s+)?(?<parent>{name}))?
                \s+(?:в|to|into)\s+(?:the\s+|a\s+)?(?<new>новую\s+папку\s+|new\s+folder\s+)?(?:папку\s+|folder\s+)?
                (?<dest>{name})(?:\s+folder)?(?:\s+(?<mk>\(создай\s+е[ёе]\)|\(create\s+it\)))?[!]?$"#
            ))
            .unwrap()
        });
        if user.contains(['\n', '\r']) || user.len() > 4096 {
            return None;
        }
        let m = COMMAND.captures(user.trim().trim_end_matches('.'))?;
        let source = unquote(m.name("source")?.as_str());
        let dest = unquote(m.name("dest")?.as_str());
        let parent = m.name("parent").map(|p| unquote(p.as_str()));
        let all = m.name("all").is_some();
        let new = m.name("new").is_some() || m.name("mk").is_some();
        if source.trim().is_empty()
            || dest.trim().is_empty()
            || (all && parent.is_some())
            || (!all && m.name("note").is_none() && !source.to_lowercase().ends_with(".md"))
            || (parent.is_some() && source.contains('/'))
        {
            return None;
        }
        Some(Self {
            source,
            parent,
            dest,
            all,
            new,
        })
    }

    /// Resolve against the same snapshot/scope as the server. No fuzzy match, no implicit mkdir.
    pub fn prepare(&self, ctx: &ToolCtx<'_>) -> Result<Option<Prerun>, ToolError> {
        let mut args = if self.all {
            let from = resolve_folder(ctx, self.source)?;
            let snap = ctx.vault.snapshot();
            let id = snap.find(&from).ok_or_else(|| ToolError::NotFound {
                path: from.to_string(),
                suggestions: vec![],
            })?;
            let paths: Vec<_> = snap
                .children(id)
                .iter()
                .map(|&id| snap.node(id))
                .filter(|n| n.is_note())
                .map(|n| n.path.as_str().replace('%', "%25"))
                .collect();
            if paths.is_empty() {
                return Ok(None);
            }
            json!({"paths": paths,"require_confirmation":true})
        } else {
            let path = if let Some(dir) = self.parent {
                let folder = resolve_folder(ctx, dir)?;
                let target = format!("{}/{}", folder.as_str().replace('%', "%25"), self.source);
                let note = resolve_note(ctx, &target)?;
                if note.parent().as_ref() != Some(&folder) {
                    return Err(ToolError::NotFound {
                        path: target,
                        suggestions: vec![],
                    });
                }
                note
            } else {
                resolve_note(ctx, self.source)?
            };
            json!({"path": path.as_str().replace('%', "%25")})
        };
        if self.new {
            args["create_parents"] = json!(true);
            args["to_folder"] = json!(self.dest);
        } else {
            let dest = resolve_folder(ctx, self.dest)?;
            args["to_folder"] = if dest.is_root() {
                json!("/")
            } else {
                json!(dest.as_str().replace('%', "%25"))
            };
        }
        Ok(Some(Prerun { name: "move", args }))
    }
}

pub(crate) fn receipt(data: &Value, lang: AppLanguage) -> Option<String> {
    let moves = data["moved"].as_array()?;
    let ru = lang == AppLanguage::Ru;
    if moves.is_empty() {
        return Some(
            if ru {
                "Всё уже в этой папке. Ничего не изменено."
            } else {
                "Everything is already in this folder. Nothing changed."
            }
            .into(),
        );
    }
    let folder = data["to_folder"].as_str()?;
    let dest = if folder.is_empty() {
        if ru {
            "корень хранилища".into()
        } else {
            "the vault root".into()
        }
    } else {
        grounded::link(folder, folder, true)
    };
    let n = moves.len();
    let mut out = if ru {
        format!("Перенесено в {dest} — {n}.")
    } else {
        format!("Moved {n} to {dest}.")
    };
    for item in moves.iter().take(30) {
        let path = item["path"].as_str()?;
        out.push_str("\n- ");
        out.push_str(&grounded::link(
            path.rsplit('/').next()?.trim_end_matches(".md"),
            path,
            item["kind"] == "folder",
        ));
    }
    if n > 30 {
        out.push_str(&if ru {
            format!("\nИ ещё {}.", n - 30)
        } else {
            format!("\nAnd {} more.", n - 30)
        });
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_command() {
        assert_eq!(
            Transfer::parse("Move A/One page.md into the Plans folder").unwrap(),
            Transfer {
                source: "A/One page.md",
                parent: None,
                dest: "Plans",
                all: false,
                new: false
            }
        );
        assert_eq!(
            Transfer::parse("Перенеси заметку «История проекта» из Работы в папку «Старые проекты».").unwrap(),
            Transfer {
                source: "История проекта",
                parent: Some("Работы"),
                dest: "Старые проекты",
                all: false,
                new: false
            }
        );
        assert!(Transfer::parse("Перенеси все заметки из папки 2024 в 2025").unwrap().all);
        assert!(
            Transfer::parse("Перенеси Work/A.md в новую папку Work/B (создай её)")
                .unwrap()
                .new
        );
        for text in [
            "Не переноси A.md в Trash",
            "Move A.md to B if approved",
            "Перенеси заметку А в Б и исправь ссылки",
            "Move all notes except B from A to C",
            "Перенеси A в Б",
            "Перенеси заметку А в Б, если её там нет",
        ] {
            assert_eq!(Transfer::parse(text), None, "{text}");
        }
    }
}
