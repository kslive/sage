//! Prompts (specs/02 R18, A6). One consistent rule set for every engine — no 1.1.0-style contradictions
//! ("only when explicitly asked" vs "FIRST use search", B2-11). Cloud models get the full prompt; small
//! local models a short one (≤ 600 tokens without the workspace) plus few-shot exchanges in their
//! native tool format (rendered by the provider's chat template from real `ChatMsg`s).

use sage_core::localization::AppLanguage;
use serde_json::{Value, json};

use crate::provider::{ChatMsg, ToolCall};

pub fn language_name(l: AppLanguage) -> &'static str {
    match l {
        AppLanguage::En => "English",
        AppLanguage::Ru => "Russian",
    }
}

/// The language to answer in: the script of the user's message (Cyrillic → Russian, Latin → English), ignoring
/// paths, note names (`….md`) and quoted names, which may be in another language than the question; `ui` when the
/// message does not decide it («ok», a bare path).
pub fn reply_language(text: &str, ui: AppLanguage) -> AppLanguage {
    let mut unquoted = String::with_capacity(text.len());
    let mut depth = 0usize;
    let mut in_code = false;
    for c in text.chars() {
        match c {
            '«' | '“' => depth += 1,
            '»' | '”' => depth = depth.saturating_sub(1),
            '`' => in_code = !in_code,
            _ if depth == 0 && !in_code => unquoted.push(c),
            _ => {}
        }
    }
    let (mut cyr, mut lat) = (0usize, 0usize);
    for w in unquoted.split_whitespace().filter(|w| !w.contains('/') && !w.to_lowercase().contains(".md")) {
        for c in w.chars().filter(|c| c.is_alphabetic()) {
            if matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё' | 'і' | 'ї' | 'є' | 'ґ') {
                cyr += 1;
            } else if c.is_ascii_alphabetic() {
                lat += 1;
            }
        }
    }
    if cyr > lat {
        AppLanguage::Ru
    } else if lat > cyr && lat >= 3 {
        AppLanguage::En
    } else {
        ui
    }
}

/// Full system prompt (cloud and ≥ 9B models).
pub fn system_full(lang: AppLanguage) -> String {
    format!(
        "You are Sage, the assistant inside the user's Markdown notes app. You work directly on the user's vault \
(a folder of .md notes) through the tools you are given.\n\
\n\
Rules:\n\
- The <workspace> block tells you where the user is right now: the vault, the current folder (cwd), the current note, \
the chat scope, the date and time. \"Here\", \"this folder\", \"this note\" refer to it. Relative paths are resolved from cwd.\n\
- Never guess what a folder or note contains and never invent notes or folders. Answer from the <workspace> block only \
when it fully answers the question (it marks cut listings with \"… N more\"); otherwise call a tool (list, read, search, \
find_by_date, …).\n\
- Write only paths you saw in a tool result or the <workspace> block: no placeholder, example or made-up paths, and \
no `../` links copied from a note's text (they are relative to that note); a note or folder that does not exist yet \
is named in plain words, without a path or .md.\n\
- Paths are vault-relative, '/'-separated, notes end with .md. If a tool says a name is ambiguous, show the candidates \
and ask which one the user means — unless the user's words already decide it. If something is not found, say so and \
offer the suggestions the tool gave.\n\
- To change a note: read it first, then call edit with exact {{old, new}} snippets taken from the text; never rewrite \
a whole note. New notes: create_note. Moving, renaming, deleting: just call the tool — Sage asks the user to confirm \
risky operations itself and tells you the outcome.\n\
- Long notes are paged: read returns total_lines and next_offset; read further pages when you need them.\n\
- When asked what a folder contains, name its subfolders and notes from the list result (up to about 15, then \
\"and N more\") and give the counts; never describe a folder you did not list.\n\
- Reply in {lang} unless the user writes in another language. Be concise and concrete. Cite notes as \
[Title](relative/path.md) links and folders as [Name](relative/path/).\n",
        lang = language_name(lang)
    )
}

/// Short system prompt for 2–4B local models (R18).
pub fn system_small(lang: AppLanguage) -> String {
    format!(
        "You are Sage, a notes assistant working on the user's vault of Markdown notes through tools.\n\
- <workspace> says where the user is (cwd, current note, date). \"Here\"/\"this folder\" = cwd.\n\
- Do not guess folder or note contents: call a tool. Only describe a folder you listed, under its exact path.\n\
- Write only paths a tool result or <workspace> showed: no placeholder, example or made-up paths (not even to \
explain), no Examples/ paths from the examples, no `../` links copied from note text. A note that does not exist is \
named in words, without .md.\n\
- Paths are relative to the vault, notes end with .md.\n\
- To change a note: read it, then edit with exact old/new text. To delete, move or rename: call the tool, Sage asks \
the user to confirm. Never say something was done unless a tool result says so.\n\
- If a tool reports several candidates, show them and ask the user which one.\n\
- \"What is in folder X\": a bulleted list of the entries from the list result, one per line (subfolders first, at \
least the first 15, then \"… and N more\"), plus the counts.\n\
- Answer in {lang}, briefly. Cite each note as a markdown link to its exact path from the tool result (keep spaces \
and punctuation, no %20).\n",
        lang = language_name(lang)
    )
}

/// Appended to a pre-run `list` result for small models (the runtime routed a "what is in folder X" question):
/// the exact counts and how to answer, right before the model writes (from the result's structured data).
pub fn list_answer_hint(data: &Value, lang: AppLanguage) -> String {
    let n = |k: &str| data.get(k).and_then(Value::as_u64).unwrap_or(0);
    let entries = data.get("entries").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let shown = entries.len() as u64;
    let more = n("total").saturating_sub(n("offset") + shown);
    let more = if more > 0 { format!(", then \"… and {more} more\"") } else { String::new() };
    // Line shapes taken from the real entries (a placeholder like `[Title](path.md)` gets copied verbatim).
    let first = |kind: &str| entries.iter().find(|e| e.get("kind").and_then(Value::as_str) == Some(kind));
    let field = |e: &Value, k: &str| e.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let mut shapes = Vec::new();
    if let Some(e) = first("folder") {
        shapes.push(format!("`- 📁 [{}]({}/)`", field(e, "title"), field(e, "path")));
    }
    if let Some(e) = first("note") {
        shapes.push(format!("`- [{}]({})`", field(e, "title"), field(e, "path")));
    }
    let shape = if shapes.is_empty() { String::new() } else { format!(", shaped like {}", shapes.join(" and ")) };
    format!(
        "\n[Sage] Answer in {}: first say that this folder has {} subfolders and {} notes directly inside ({} notes on \
all levels); then list all {shown} entries shown above in their order, one short line each, nothing else on the \
line{shape}{more}. Never add entries that are not shown above.",
        language_name(lang),
        n("direct_folders"),
        n("direct_notes"),
        n("recursive_notes"),
    )
}

/// Before the listing hint for a routed «где я?»: say where the user is (the current folder and the open note).
pub fn where_answer_hint(current_note: Option<&str>) -> String {
    match current_note {
        Some(p) => {
            let name = p.rsplit('/').next().unwrap_or(p);
            let name = name.strip_suffix(".md").unwrap_or(name);
            format!("\n[Sage] Start with where the user is: the current folder (cwd) and the open note «{name}».")
        }
        None => "\n[Sage] Start with where the user is: the current folder (cwd).".to_string(),
    }
}

pub fn workspace_section(block: &str) -> String {
    let b = block.trim();
    if b.starts_with("<workspace") { format!("\n{b}\n") } else { format!("\n<workspace>\n{b}\n</workspace>\n") }
}

pub fn summary_section(summary: &str) -> String {
    format!("\nSummary of the earlier part of this conversation:\n{}\n", summary.trim())
}

/// Few-shot exchanges for small models (R18): a folder question (ru) and a date question (en). The
/// example paths live under `Examples/` so they cannot be confused with the user's vault.
pub fn few_shot() -> Vec<ChatMsg> {
    let c1 = ToolCall { id: "example-1".into(), name: "list".into(), args: json!({ "path": "Examples/Projects" }) };
    let c2 = ToolCall { id: "example-2".into(), name: "find_by_date".into(), args: json!({ "date": "yesterday", "path": "Examples/Meetings" }) };
    vec![
        ChatMsg::user("(example) что лежит в папке Examples/Projects?"),
        ChatMsg::assistant_calls("", vec![c1.clone()]),
        ChatMsg::tool(
            &c1,
            "Folder Examples/Projects/: 3 notes and 2 folders directly inside; 9 notes in total (all levels).\n\
📁 Examples/Projects/Archive/ (4 notes)\n📁 Examples/Projects/Drafts/ (2 notes)\n\
📄 Examples/Projects/Budget.md · 3 KB · 2026-01-13\n📄 Examples/Projects/Ideas.md · 1 KB · 2026-01-12\n\
📄 Examples/Projects/Plan.md · 2 KB · 2026-01-10",
        ),
        ChatMsg::assistant(
            "В папке Examples/Projects — 2 подпапки и 3 заметки (всего 9 заметок):\n\
- 📁 [Archive](Examples/Projects/Archive/)\n- 📁 [Drafts](Examples/Projects/Drafts/)\n\
- [Budget](Examples/Projects/Budget.md)\n- [Ideas](Examples/Projects/Ideas.md)\n- [Plan](Examples/Projects/Plan.md)",
        ),
        ChatMsg::user("(example) what meetings did I have yesterday in Meetings?"),
        ChatMsg::assistant_calls("", vec![c2.clone()]),
        ChatMsg::tool(&c2, "1 note dated 2026-01-14 under Examples/Meetings/\n📄 Examples/Meetings/2026-01-14 Sync.md (filename date)"),
        ChatMsg::assistant("Yesterday you had one meeting: [2026-01-14 Sync](Examples/Meetings/2026-01-14 Sync.md)."),
    ]
}

/// Appended (as a user-role runtime note) when the loop forces a final answer.
pub fn force_final_note(reason: ForceReason) -> String {
    let why = match reason {
        ForceReason::Budget => "The tool budget for this answer is used up.",
        ForceReason::Repair => "The tool calls could not be fixed.",
        ForceReason::Empty => "You did not answer yet.",
        ForceReason::Repeat => {
            return "[Sage] You already have the result of that call above; calling it again gives the same result. \
Do not call tools now. Answer the user from the results above."
                .to_string();
        }
    };
    format!(
        "[Sage] {why} Do not call tools now. Answer the user with what you already know, and say briefly what you \
could not do."
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForceReason {
    Budget,
    Repair,
    Empty,
    /// The model repeated a call whose result it already has.
    Repeat,
}

/// 1.1.0 compaction request (`ChatViewModel.swift:189-191`).
pub const COMPACT_INSTRUCTION: &str =
    "Summarize this conversation as 3-6 short bullet points: key facts, decisions and open tasks. Keep note names and paths.";

pub fn compact_system(lang: AppLanguage) -> String {
    format!("You are Sage, a writing assistant. Respond in {}.", language_name(lang))
}

/// Inline editor actions (`RealAICoordinator.swift:98-137`, zh removed). Returns (system, user).
pub fn inline(action: InlineAction, selection: &str, document: &str, user_prompt: &str, lang: AppLanguage) -> (String, String) {
    let cut = |s: &str| -> String { s.chars().take(6000).collect() };
    let context = if selection.is_empty() { document } else { selection };
    let language = language_name(lang);
    match action {
        InlineAction::Transform if selection.is_empty() => (
            format!(
                "You are a markdown editing engine. The user gives an instruction; produce the text that fulfils it, ready to be inserted at the cursor. Output ONLY the resulting markdown text — no preamble, no explanations, no surrounding quotes or code fences. Keep the language of the surrounding document unless the instruction says otherwise.\n\nDOCUMENT:\n{}",
                cut(document)
            ),
            user_prompt.to_string(),
        ),
        InlineAction::Transform => (
            format!(
                "You are a markdown editing engine. The user selected a fragment and gives an instruction. Apply the instruction to the SELECTED TEXT and output ONLY the resulting replacement text — no preamble, no explanations, no surrounding quotes or code fences. Return the WHOLE edited fragment, not a comment about it. ALWAYS produce a CHANGED version that reflects the instruction — never echo the input unchanged. Preserve the original language unless the instruction says otherwise.\n\nSELECTED TEXT:\n{}",
                cut(selection)
            ),
            if user_prompt.is_empty() { "Rewrite the selected text.".into() } else { user_prompt.to_string() },
        ),
        InlineAction::Improve => (
            format!("You are a markdown editing engine. Output ONLY the resulting text.\n\nTEXT:\n{}", cut(context)),
            "Apply this: improve clarity and style. Output ONLY the improved text, no explanations.".into(),
        ),
        InlineAction::Summary => (
            format!("You are Sage, a writing assistant. Respond in {language}.\n\nTEXT:\n{}", cut(context)),
            "Summarize the text concisely.".into(),
        ),
        InlineAction::Continue => (
            format!("You are a markdown editing engine. Output ONLY the new text to append.\n\nTEXT:\n{}", cut(context)),
            "Continue writing naturally. Output ONLY the continuation.".into(),
        ),
        InlineAction::Ask => (
            format!(
                "You are Sage, a writing assistant inside a Markdown editor. Answer the user's question about the text below — do NOT rewrite or output the text itself. Respond in {language}.\n\nTEXT:\n{}",
                cut(context)
            ),
            if user_prompt.is_empty() { "Answer questions about the text below.".into() } else { user_prompt.to_string() },
        ),
    }
}

/// `AIAction` (`EditorModels.swift:14`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InlineAction {
    Ask,
    Continue,
    Summary,
    Improve,
    Transform,
}

impl InlineAction {
    /// `.answer` modes: an empty result is an error (`EditorViewModel.swift:292-334`).
    pub fn is_answer(self) -> bool {
        matches!(self, InlineAction::Ask | InlineAction::Summary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_prompt_is_short() {
        let n = crate::tokens::estimate(&system_small(AppLanguage::Ru));
        assert!(n <= 600, "{n}");
        let fs: usize = crate::tokens::estimate_msgs(&few_shot());
        assert!(n + fs <= 600, "{}", n + fs);
    }

    #[test]
    fn answer_language_follows_the_message() {
        use AppLanguage::{En, Ru};
        assert_eq!(reply_language("What's in the folder Work/W/Meetings?", Ru), En);
        assert_eq!(reply_language("Move Pets/Pilot — Безопасность.md into the Helpers folder", Ru), En);
        assert_eq!(reply_language("Прочитай заметку «Harbor Project»", En), Ru);
        assert_eq!(reply_language("да", En), Ru);
        assert_eq!(reply_language("ok", Ru), Ru);
        assert_eq!(reply_language("Work/W/Meetings", En), En);
    }

    #[test]
    fn no_contradictory_rules() {
        let p = system_full(AppLanguage::En).to_lowercase();
        assert!(!p.contains("only when explicitly asked"));
        assert!(!p.contains("do not call list"));
    }

    #[test]
    fn inline_prompts_cut_at_6000_chars() {
        let doc = "я".repeat(10_000);
        let (sys, user) = inline(InlineAction::Summary, "", &doc, "", AppLanguage::Ru);
        assert_eq!(sys.matches('я').count(), 6000);
        assert_eq!(user, "Summarize the text concisely.");
        let (_, u) = inline(InlineAction::Transform, "sel", &doc, "", AppLanguage::En);
        assert_eq!(u, "Rewrite the selected text.");
    }
}
