//! Chat templates with tools render byte-equal to Hugging Face `transformers` 4.57.3
//! (`render_jinja_template`, the engine of `apply_chat_template`) for Qwen3.5 (Qwen3-Coder XML),
//! Qwen3 2507 / Qwen3 8B (Hermes JSON) and GigaChat 3.1 Lightning @ 8b02853 (`<|function_call|>`).
//!
//! Goldens: `tests/fixtures/chat_templates/<model>/<case>.golden.txt`, rendered from
//! `<case>.context.json` (written by the ignored `dump_contexts` test) by
//! `tests/fixtures/chat_templates/render_goldens.py` in a scratch venv with transformers 4.57.3.
use kit_llm::chat::{self, ChatMessage, TemplateOpts, ToolCall, ToolDef};
use serde_json::{Map, Value, json};
use std::path::PathBuf;

const MODELS: [&str; 4] = ["qwen3_5", "qwen3_2507", "qwen3_8b", "gigachat3_1"];

fn dir(model: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/chat_templates").join(model)
}

fn args(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

fn tools() -> Vec<ToolDef> {
    vec![
        ToolDef::new(
            "list",
            "List a folder of the vault: subfolders and notes with counts.",
            json!({"type": "object", "properties": {
                "path": {"type": "string", "description": "Folder path relative to the vault root; \"\" = root"},
                "limit": {"type": "integer", "description": "Max entries", "minimum": 1, "maximum": 200, "default": 50},
                "recursive": {"type": "boolean", "default": false}
            }, "required": ["path"]}),
        ),
        ToolDef::new(
            "search",
            "Найти заметки по тексту.\nВозвращает пути и фрагменты.",
            json!({"type": "object", "properties": {
                "query": {"type": "string"},
                "sort": {"type": "string", "enum": ["relevance", "date"]},
                "tags": {"type": "array", "items": {"type": "string"}},
                "since": {"type": "string", "format": "date"}
            }, "required": ["query"]}),
        ),
        ToolDef::new("get_context", "Where am I: vault, folder, note, date.", json!({"type": "object", "properties": {}})),
    ]
}

fn call(id: &str, name: &str, a: Value) -> ToolCall {
    ToolCall { id: id.into(), name: name.into(), arguments: args(a) }
}

fn cases() -> Vec<(&'static str, Vec<ChatMessage>, Vec<ToolDef>, TemplateOpts)> {
    let sys = ChatMessage::system("Ты — ассистент Sage. Отвечай по-русски.\n<workspace>vault: demo-space; folder: Work/W</workspace>");
    let user = ChatMessage::user("что лежит в папке Work/W/Meetings?");
    let c1 = call("call_0", "list", json!({"path": "Work/W/Meetings", "limit": 20}));
    let c2 = call("call_1", "search", json!({"query": "бюджет <Q3> & \"план\"", "tags": ["work", "q3"], "sort": "date"}));
    let c3 = call("call_2", "list", json!({"path": "", "recursive": true}));
    let off = TemplateOpts { enable_thinking: Some(false), ..TemplateOpts::default() };
    let on = TemplateOpts { enable_thinking: Some(true), ..TemplateOpts::default() };
    vec![
        ("plain", vec![sys.clone(), user.clone()], vec![], off.clone()),
        ("tools_first_step", vec![sys.clone(), user.clone()], tools(), off.clone()),
        ("tools_no_system", vec![user.clone()], tools(), off.clone()),
        (
            "tool_round",
            vec![sys.clone(), user.clone(), ChatMessage::assistant_calls("", vec![c1.clone()]), ChatMessage::tool(&c1, "2026-12-11.md\n2026-12-10.md")],
            tools(),
            off.clone(),
        ),
        (
            "multi_turn",
            vec![
                sys.clone(),
                user.clone(),
                ChatMessage::assistant_calls("Смотрю папку и ищу.", vec![c1.clone(), c2.clone()]),
                ChatMessage::tool(&c1, "2 notes"),
                ChatMessage::tool(&c2, "{\"hits\": [\"Work/W/Meetings/2026-12-11.md\"]}"),
                ChatMessage::assistant("В папке 2 заметки: [2026-12-11](Work/W/Meetings/2026-12-11.md)."),
                ChatMessage::user("а в корне?"),
                ChatMessage::assistant_calls("", vec![c3.clone()]),
                ChatMessage::tool(&c3, "Work/\nInbox.md"),
            ],
            tools(),
            off.clone(),
        ),
        ("thinking_on", vec![sys.clone(), user.clone()], tools(), on),
    ]
}

#[test]
fn templates_with_tools_match_transformers() {
    let mut checked = 0;
    for model in MODELS {
        let d = dir(model);
        let template = std::fs::read_to_string(d.join("chat_template.jinja")).unwrap();
        let cfg: Map<String, Value> = serde_json::from_str(&std::fs::read_to_string(d.join("tokenizer_config.json")).unwrap()).unwrap();
        for (name, msgs, tools, opts) in cases() {
            let golden = d.join(format!("{name}.golden.txt"));
            let want = std::fs::read_to_string(&golden).unwrap_or_else(|e| panic!("{}: {e}", golden.display()));
            let got = chat::render_chat(&template, &cfg, &msgs, &tools, &opts).unwrap();
            if got != want {
                let at = got.bytes().zip(want.bytes()).take_while(|(a, b)| a == b).count();
                panic!(
                    "{model}/{name}: differs at byte {at}\n--- got ---\n{}\n--- want ---\n{}",
                    &got[at.saturating_sub(80).min(got.len())..(at + 80).min(got.len())],
                    &want[at.saturating_sub(80).min(want.len())..(at + 80).min(want.len())]
                );
            }
            checked += 1;
        }
    }
    assert_eq!(checked, MODELS.len() * cases().len());
}

#[test]
fn tool_format_detected_per_model() {
    use kit_llm::ToolFormat;
    let want = [ToolFormat::Qwen3CoderXml, ToolFormat::HermesJson, ToolFormat::HermesJson, ToolFormat::GigaChatFunctionCall];
    for (model, fmt) in MODELS.iter().zip(want) {
        let t = std::fs::read_to_string(dir(model).join("chat_template.jinja")).unwrap();
        assert_eq!(ToolFormat::detect(&t), Some(fmt), "{model}");
    }
}

/// Writes `<case>.context.json` for the Python reference renderer.
#[test]
#[ignore = "regenerates golden inputs"]
fn dump_contexts() {
    for model in MODELS {
        let d = dir(model);
        let cfg: Map<String, Value> = serde_json::from_str(&std::fs::read_to_string(d.join("tokenizer_config.json")).unwrap()).unwrap();
        for (name, msgs, tools, opts) in cases() {
            let ctx = chat::template_context_json(&cfg, &msgs, &tools, &opts).unwrap();
            std::fs::write(d.join(format!("{name}.context.json")), ctx).unwrap();
        }
    }
}
