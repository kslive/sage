//! Chat messages with tool calls, tool definitions, the model's native tool format, and chat-template
//! rendering with `tools` (Hugging Face `apply_chat_template(messages, tools=…)` semantics, see
//! [`crate::jinja`]). Messages are passed to the template in the OpenAI/transformers shape:
//! `{"role", "content", "reasoning_content"?, "tool_calls"?: [{"type": "function", "function": {"name",
//! "arguments": <dict>}}], "tool_call_id"?, "name"?}`; tools as `{"type": "function", "function": {"name",
//! "description", "parameters"}}`.
use crate::jinja;
use crate::{AdditionalContext, LlmError};
use minijinja::value::Value as JValue;
use serde_json::{Map, Value};

/// Message author.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }
}

/// A parsed (or history) tool call. `arguments` is passed back to templates as a dict.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    /// Local models emit no ids; the parser assigns `call_<n>` (unique within a generation).
    pub id: String,
    pub name: String,
    pub arguments: Map<String, Value>,
}

/// One chat message.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    /// Assistant tool calls (rendered by the template in the model's native format).
    pub tool_calls: Vec<ToolCall>,
    /// Tool results: the call this answers.
    pub tool_call_id: Option<String>,
    /// Tool results: the tool name.
    pub name: Option<String>,
    /// Assistant reasoning (`reasoning_content`; Qwen3.5 renders it after the last user query).
    pub reasoning: Option<String>,
}

impl ChatMessage {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        ChatMessage { role, content: content.into(), tool_calls: Vec::new(), tool_call_id: None, name: None, reasoning: None }
    }
    pub fn system(content: impl Into<String>) -> Self {
        Self::new(Role::System, content)
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self::new(Role::User, content)
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new(Role::Assistant, content)
    }
    /// Assistant turn that called tools (`content` = any text before the calls).
    pub fn assistant_calls(content: impl Into<String>, calls: Vec<ToolCall>) -> Self {
        ChatMessage { tool_calls: calls, ..Self::new(Role::Assistant, content) }
    }
    /// Tool result for `call`.
    pub fn tool(call: &ToolCall, result: impl Into<String>) -> Self {
        ChatMessage { tool_call_id: Some(call.id.clone()), name: Some(call.name.clone()), ..Self::new(Role::Tool, result) }
    }
}

/// A tool as the model sees it, plus grammar hints.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments (object / string / integer / number / boolean / array / enum).
    pub parameters: Value,
    /// Arguments that must name an EXISTING vault path (grammar: one of the [`crate::grammar::PathTrie`] entries).
    pub path_params: Vec<String>,
    /// Arguments that name a NEW path (grammar: an existing folder prefix + a new leaf without '/').
    pub new_path_params: Vec<String>,
}

impl ToolDef {
    pub fn new(name: impl Into<String>, description: impl Into<String>, parameters: Value) -> Self {
        ToolDef {
            name: name.into(),
            description: description.into(),
            parameters,
            path_params: Vec::new(),
            new_path_params: Vec::new(),
        }
    }
}

/// The model's native tool-call syntax, detected from its chat template.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolFormat {
    /// Qwen3 / Qwen2.5: `<tool_call>\n{"name": …, "arguments": {…}}\n</tool_call>`.
    HermesJson,
    /// Qwen3.5 / Qwen3-Coder: `<tool_call>\n<function=NAME>\n<parameter=ARG>\nvalue\n</parameter>\n</function>\n</tool_call>`.
    Qwen3CoderXml,
    /// GigaChat 3.x: `<|function_call|>{"name": …, "arguments": {…}}` then `<|message_sep|>` (no end tag).
    GigaChatFunctionCall,
}

impl ToolFormat {
    /// Detects the format from a chat template (`None` = the template renders no tools).
    pub fn detect(template: &str) -> Option<ToolFormat> {
        if template.contains("<|function_call|>") {
            Some(ToolFormat::GigaChatFunctionCall)
        } else if template.contains("<function=") && template.contains("<parameter=") {
            Some(ToolFormat::Qwen3CoderXml)
        } else if template.contains("<tool_call>") {
            Some(ToolFormat::HermesJson)
        } else {
            None
        }
    }

    /// The text that opens a call (an added token in every supported vocabulary).
    pub fn opener(self) -> &'static str {
        match self {
            ToolFormat::HermesJson | ToolFormat::Qwen3CoderXml => "<tool_call>",
            ToolFormat::GigaChatFunctionCall => "<|function_call|>",
        }
    }

    /// The text that closes a call (`None` for GigaChat: the JSON object ends the call).
    pub fn closer(self) -> Option<&'static str> {
        match self {
            ToolFormat::HermesJson | ToolFormat::Qwen3CoderXml => Some("</tool_call>"),
            ToolFormat::GigaChatFunctionCall => None,
        }
    }

    /// Extra end-of-message markers the generation stops at (besides the EOS ids).
    pub fn end_of_message(self) -> &'static [&'static str] {
        match self {
            ToolFormat::GigaChatFunctionCall => &["<|message_sep|>"],
            _ => &[],
        }
    }
}

/// Rendering options.
#[derive(Clone, Debug)]
pub struct TemplateOpts {
    pub add_generation_prompt: bool,
    /// `enable_thinking` template variable (`None` = not passed).
    pub enable_thinking: Option<bool>,
    /// Further template variables.
    pub extra: AdditionalContext,
}

impl Default for TemplateOpts {
    fn default() -> Self {
        TemplateOpts { add_generation_prompt: true, enable_thinking: None, extra: AdditionalContext::new() }
    }
}

/// swift-transformers / transformers `specialTokenAttributes` passed to templates.
pub(crate) const SPECIAL_TOKEN_ATTRIBUTES: [&str; 8] =
    ["bos_token", "eos_token", "unk_token", "sep_token", "pad_token", "cls_token", "mask_token", "additional_special_tokens"];

fn ordered(entries: Vec<(&str, JValue)>) -> JValue {
    jinja::map(entries)
}

/// A message as the template sees it. Messages without tool data stay `{"role", "content"}`
/// (Ember parity for plain chats).
pub fn message_value(m: &ChatMessage) -> JValue {
    let mut e: Vec<(&str, JValue)> = vec![("role", JValue::from(m.role.as_str())), ("content", JValue::from(m.content.as_str()))];
    if let Some(r) = &m.reasoning {
        e.push(("reasoning_content", JValue::from(r.as_str())));
    }
    if !m.tool_calls.is_empty() {
        let calls: Vec<JValue> = m
            .tool_calls
            .iter()
            .map(|c| {
                let args = jinja::json_to_value(&Value::Object(c.arguments.clone()));
                let mut ce = Vec::new();
                if !c.id.is_empty() {
                    ce.push(("id", JValue::from(c.id.as_str())));
                }
                ce.push(("type", JValue::from("function")));
                ce.push(("function", ordered(vec![("name", JValue::from(c.name.as_str())), ("arguments", args)])));
                ordered(ce)
            })
            .collect();
        e.push(("tool_calls", JValue::from(calls)));
    }
    if let Some(id) = &m.tool_call_id {
        e.push(("tool_call_id", JValue::from(id.as_str())));
    }
    if let Some(n) = &m.name {
        e.push(("name", JValue::from(n.as_str())));
    }
    ordered(e)
}

/// A tool as the template sees it.
pub fn tool_value(t: &ToolDef) -> JValue {
    ordered(vec![
        ("type", JValue::from("function")),
        (
            "function",
            ordered(vec![
                ("name", JValue::from(t.name.as_str())),
                ("description", JValue::from(t.description.as_str())),
                ("parameters", jinja::json_to_value(&t.parameters)),
            ]),
        ),
    ])
}

/// The full template context: `messages`, `tools` (only when non-empty), `add_generation_prompt`,
/// `enable_thinking`, `extra`, then the special tokens of `tokenizer_config` (string or AddedToken
/// `content`).
pub fn template_context(
    tokenizer_config: &Map<String, Value>,
    messages: &[ChatMessage],
    tools: &[ToolDef],
    opts: &TemplateOpts,
) -> JValue {
    let mut e: Vec<(String, JValue)> =
        vec![("messages".into(), JValue::from(messages.iter().map(message_value).collect::<Vec<_>>()))];
    if !tools.is_empty() {
        e.push(("tools".into(), JValue::from(tools.iter().map(tool_value).collect::<Vec<_>>())));
    }
    e.push(("add_generation_prompt".into(), JValue::from(opts.add_generation_prompt)));
    if let Some(t) = opts.enable_thinking {
        e.push(("enable_thinking".into(), JValue::from(t)));
    }
    for (k, v) in &opts.extra {
        e.push((k.clone(), jinja::json_to_value(v)));
    }
    for (k, v) in tokenizer_config {
        if SPECIAL_TOKEN_ATTRIBUTES.contains(&k.as_str()) && !v.is_null() {
            let value = match v {
                Value::Object(o) => o.get("content").filter(|c| c.is_string()).unwrap_or(v),
                _ => v,
            };
            e.retain(|(key, _)| key != k);
            e.push((k.clone(), jinja::json_to_value(value)));
        }
    }
    jinja::map(e)
}

/// Renders `template` for `messages` + `tools`.
pub fn render_chat(
    template: &str,
    tokenizer_config: &Map<String, Value>,
    messages: &[ChatMessage],
    tools: &[ToolDef],
    opts: &TemplateOpts,
) -> Result<String, LlmError> {
    jinja::render(template, &template_context(tokenizer_config, messages, tools, opts))
}

/// The context as JSON text (insertion order kept) — what the Python reference renderer is fed.
pub fn template_context_json(
    tokenizer_config: &Map<String, Value>,
    messages: &[ChatMessage],
    tools: &[ToolDef],
    opts: &TemplateOpts,
) -> Result<String, LlmError> {
    jinja::PyJson::default()
        .dumps(&template_context(tokenizer_config, messages, tools, opts))
        .map_err(|e| LlmError::Template(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_formats() {
        assert_eq!(ToolFormat::detect("{{- '<tool_call>\\n<function=' + n + '>\\n<parameter=' }}"), Some(ToolFormat::Qwen3CoderXml));
        assert_eq!(ToolFormat::detect("<tool_call>\\n{\"name\": "), Some(ToolFormat::HermesJson));
        assert_eq!(ToolFormat::detect("function_call=\"<|function_call|>\""), Some(ToolFormat::GigaChatFunctionCall));
        assert_eq!(ToolFormat::detect("<|im_start|>"), None);
    }

    #[test]
    fn plain_messages_stay_role_content() {
        let v = message_value(&ChatMessage::user("hi"));
        assert_eq!(jinja::PyJson::default().dumps(&v).unwrap(), r#"{"role": "user", "content": "hi"}"#);
    }
}
