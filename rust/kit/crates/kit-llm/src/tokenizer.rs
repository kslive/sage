//! Tokenizer + chat template — port of Ember 1.7.1's `EmberTokenizerLoader` / `TokenizerBridge`
//! (`Services/Summary/ModelIO.swift:57-150`) over swift-transformers 0.1.24 semantics
//! (`PreTrainedTokenizer.applyChatTemplate`, `Tokenizer.swift:492-589`), using `tokenizers`
//! 0.23.2 + `minijinja` 3.1.0 (+ pycompat) — research/ml-stack.md §2.6.
use crate::chat::{self, ChatMessage, TemplateOpts, ToolDef, ToolFormat};
use crate::{AdditionalContext, LlmError};
use serde_json::{Map, Value};
use std::path::Path;
use std::sync::{Arc, OnceLock};

/// Plain ChatML used when a repo ships no usable template (`ModelIO.swift:113-115`).
pub const CHATML_TEMPLATE: &str = "{% for message in messages %}<|im_start|>{{ message['role'] }}\n{{ message['content'] }}<|im_end|>\n{% endfor %}<|im_start|>assistant\n";

/// Qwen3 Instruct-2507's `chat_template.jinja` (Hermes JSON tools), for snapshots without a template.
pub const QWEN3_TOOL_TEMPLATE: &str = include_str!("templates/qwen3_instruct_2507.jinja");

/// `TokenizerBridge` (+ the upstream `PreTrainedTokenizer` pieces the Swift loader relies on).
pub struct ChatTokenizer {
    tokenizer: tokenizers::Tokenizer,
    tokenizer_config: Map<String, Value>,
    template_override: Option<String>,
    eos_token: Option<String>,
    unknown_token: Option<String>,
    /// [`crate::script_guard::cjk_token_ids`], computed on first use.
    cjk_token_ids: OnceLock<Vec<u32>>,
    /// Byte strings of every id (grammar-constrained decoding), built on first use.
    vocab_index: OnceLock<Arc<crate::grammar::VocabIndex>>,
}

/// `addedTokenAsString`: a string, or the `content` of an AddedToken dictionary.
fn token_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.get("content").and_then(Value::as_str).map(str::to_owned),
        _ => None,
    }
}

impl ChatTokenizer {
    /// Swift `EmberTokenizerLoader.load(from:)`: chat_template.jinja (non-empty) → override; else if
    /// the tokenizer's own template cannot render `[{"role":"user","content":"x"}]` → ChatML;
    /// else no override (tokenizer_config template).
    pub fn load(dir: &Path) -> Result<ChatTokenizer, LlmError> {
        let tokenizer = tokenizers::Tokenizer::from_file(dir.join("tokenizer.json"))
            .map_err(|e| LlmError::Tokenizer(e.to_string()))?;
        let tokenizer_config = match std::fs::read(dir.join("tokenizer_config.json")) {
            Ok(d) => match serde_json::from_slice::<Value>(&d) {
                Ok(Value::Object(o)) => o,
                Ok(_) => Map::new(),
                Err(e) => return Err(LlmError::Tokenizer(format!("tokenizer_config.json: {e}"))),
            },
            Err(_) => Map::new(),
        };
        let eos_token = tokenizer_config.get("eos_token").and_then(token_string);
        let unknown_token = tokenizer_config.get("unk_token").and_then(token_string);
        let mut t = ChatTokenizer {
            tokenizer,
            tokenizer_config,
            template_override: None,
            eos_token,
            unknown_token,
            cjk_token_ids: OnceLock::new(),
            vocab_index: OnceLock::new(),
        };
        let jinja = std::fs::read_to_string(dir.join("chat_template.jinja")).ok().filter(|s| !s.is_empty());
        if let Some(text) = jinja {
            t.template_override = Some(text);
        } else if t.apply_chat_template(&[ChatMessage::user("x")], None).is_err() {
            t.template_override = Some(CHATML_TEMPLATE.to_owned());
        }
        Ok(t)
    }

    pub fn template_override(&self) -> Option<&str> {
        self.template_override.as_deref()
    }

    /// Swaps in a tool-capable template when the snapshot ships none: Sage 1.x downloads of
    /// Qwen3 repos skipped `chat_template.jinja` (HubApi globs), leaving the ChatML fallback, which
    /// renders no tools. Qwen vocabularies (an added `<tool_call>` token) get the official Qwen3
    /// Instruct-2507 template (Hermes JSON tools); everything else is unchanged. Returns whether
    /// the template was replaced.
    pub fn ensure_tool_template(&mut self) -> bool {
        if self.tool_format().is_some() || self.tokenizer.token_to_id("<tool_call>").is_none() {
            return false;
        }
        self.template_override = Some(QWEN3_TOOL_TEMPLATE.to_owned());
        true
    }

    /// The template in use (override, else tokenizer_config), if any.
    pub fn template(&self) -> Option<String> {
        self.template_override.clone().or_else(|| self.config_template())
    }

    /// The model's native tool-call format, detected from its template (`None` = no tool support).
    pub fn tool_format(&self) -> Option<ToolFormat> {
        self.template().as_deref().and_then(ToolFormat::detect)
    }

    /// `tokenizer_config.json` (special tokens are passed to templates from here).
    pub fn tokenizer_config(&self) -> &Map<String, Value> {
        &self.tokenizer_config
    }

    /// The underlying `tokenizers` tokenizer.
    pub fn inner(&self) -> &tokenizers::Tokenizer {
        &self.tokenizer
    }

    /// Vocabulary ids that would emit CJK text (computed once per tokenizer, then cached).
    pub fn cjk_token_ids(&self) -> &[u32] {
        self.cjk_token_ids.get_or_init(|| crate::script_guard::cjk_token_ids(&self.tokenizer))
    }

    /// Raw bytes of every token id (computed once per tokenizer, then cached).
    pub fn vocab_index(&self) -> Arc<crate::grammar::VocabIndex> {
        self.vocab_index.get_or_init(|| Arc::new(crate::grammar::VocabIndex::new(&self.tokenizer))).clone()
    }

    /// `encode(text:addSpecialTokens:)`.
    pub fn encode(&self, text: &str, add_special_tokens: bool) -> Result<Vec<u32>, LlmError> {
        self.tokenizer
            .encode(text, add_special_tokens)
            .map(|e| e.get_ids().to_vec())
            .map_err(|e| LlmError::Tokenizer(e.to_string()))
    }

    /// `decode(tokenIds:)` (`skipSpecialTokens: false`).
    pub fn decode(&self, ids: &[u32]) -> String {
        self.tokenizer.decode(ids, false).unwrap_or_default()
    }

    pub fn convert_token_to_id(&self, token: &str) -> Option<u32> {
        self.tokenizer.token_to_id(token)
    }

    /// `eosTokenId` (tokenizer_config `eos_token` → id).
    pub fn eos_token_id(&self) -> Option<u32> {
        self.eos_token.as_deref().and_then(|t| self.convert_token_to_id(t))
    }

    /// `unknownTokenId` (tokenizer_config `unk_token` → id; `null` for Qwen).
    pub fn unknown_token_id(&self) -> Option<u32> {
        self.unknown_token.as_deref().and_then(|t| self.convert_token_to_id(t))
    }

    /// The tokenizer_config template (`chat_template` string, or the `default` entry of a list).
    fn config_template(&self) -> Option<String> {
        match self.tokenizer_config.get("chat_template")? {
            Value::String(s) => Some(s.clone()),
            Value::Array(a) => a.iter().find_map(|item| {
                (item.get("name")?.as_str()? == "default").then(|| item.get("template")?.as_str().map(str::to_owned))?
            }),
            _ => None,
        }
    }

    /// `applyChatTemplate(messages:tools: nil, additionalContext:)` → token ids.
    /// Errors with [`LlmError::MissingChatTemplate`] when no template is available.
    pub fn apply_chat_template(
        &self,
        messages: &[ChatMessage],
        additional_context: Option<&AdditionalContext>,
    ) -> Result<Vec<u32>, LlmError> {
        let rendered = self.render_chat_template(messages, additional_context)?;
        self.encode(&rendered, false)
    }

    /// The rendered prompt string (before encoding).
    pub fn render_chat_template(
        &self,
        messages: &[ChatMessage],
        additional_context: Option<&AdditionalContext>,
    ) -> Result<String, LlmError> {
        let opts = TemplateOpts { extra: additional_context.cloned().unwrap_or_default(), ..TemplateOpts::default() };
        self.apply_chat_template_with_tools(messages, &[], &opts)
    }

    /// `apply_chat_template(messages, tools=tools, tokenize=False, …)` — the prompt string with the
    /// tools rendered by the model's own template; tool-call `arguments` are passed as dicts.
    pub fn apply_chat_template_with_tools(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDef],
        opts: &TemplateOpts,
    ) -> Result<String, LlmError> {
        let template = match &self.template_override {
            Some(t) => t.clone(),
            None => self.config_template().ok_or(LlmError::MissingChatTemplate)?,
        };
        chat::render_chat(&template, &self.tokenizer_config, messages, tools, opts)
    }
}

/// Renders a HF chat template the way transformers does (see [`crate::jinja`]): trim_blocks +
/// lstrip_blocks, Python string methods via pycompat, Python `tojson` / `string`.
pub fn render_template(template: &str, ctx: &Value) -> Result<String, LlmError> {
    crate::jinja::render(template, &crate::jinja::json_to_value(ctx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chatml_fallback_renders_like_swift() {
        let ctx = serde_json::json!({
            "messages": [{"role": "system", "content": "S"}, {"role": "user", "content": "U"}],
            "add_generation_prompt": true,
        });
        // Both swift Jinja 1.3.0 (`preprocess`: `removeLast()` of a trailing "\n") and minijinja
        // (keep_trailing_newline = false) drop the template's final newline, so Ember's ChatML
        // fallback prompt ends in "assistant" without "\n".
        assert_eq!(
            render_template(CHATML_TEMPLATE, &ctx).unwrap(),
            "<|im_start|>system\nS<|im_end|>\n<|im_start|>user\nU<|im_end|>\n<|im_start|>assistant"
        );
    }
}
