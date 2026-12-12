//! Local LLM on MLX (Qwen3, Qwen3.5, DeepSeek-V3/GigaChat), KV caches, sampling, generation,
//! tokenizer + chat template, HF downloads; local tool calling (templates with tools, streaming
//! tool-call parsers, grammar-constrained sampling, a resident model host with a prefix cache).
//!
//! Port of the mlx-swift-lm 3.31.4 subset Ember 1.7.1 uses plus its `Services/Summary/ModelIO.swift`
//! (ported from ember-llm). See `API.md` (contract for apps) and `PORTING_NOTES.md`.

pub mod chat;
pub mod config;
mod container;
pub mod deepseek_v3;
pub mod evaluate;
mod gated_delta;
pub mod grammar;
pub mod host;
pub mod hub;
pub mod jinja;
pub mod kv_cache;
pub mod memory;
pub mod model;
pub mod qwen35;
pub mod sample;
pub mod script_guard;
pub mod text;
pub mod think_stripper;
pub mod tokenizer;
pub mod tool_parser;

pub use chat::{ChatMessage, Role, TemplateOpts, ToolCall, ToolDef, ToolFormat};
pub use container::{ModelContainer, ModelContext};
pub use evaluate::{GenerateOutput, StopReason};
pub use grammar::{CallPolicy, GrammarMask, PathTrie};
pub use host::{GenFinish, GenRequest, GenStats, GrammarOpts, HostConfig, ModelHost, ModelSpec};
pub use kv_cache::{PromptCache, trim_prompt_cache};
pub use text::NaiveStreamingDetokenizer;
pub use tool_parser::{ParseEvent, ToolCallParser};

/// Extra chat-template variables (Swift `additionalContext`), e.g. `{"enable_thinking": false}`.
pub type AdditionalContext = serde_json::Map<String, serde_json::Value>;

/// `MLXLMCommon.GenerateParameters` (same defaults). Presence/frequency penalties and
/// `kvScheme` are omitted: Ember never sets them.
#[derive(Clone, Debug, PartialEq)]
pub struct GenerateParameters {
    pub max_tokens: Option<usize>,
    /// Rotating cache size. Ember never sets it; must stay `None` (not ported).
    pub max_kv_size: Option<usize>,
    pub kv_bits: Option<i32>,
    pub kv_group_size: i32,
    pub quantized_kv_start: usize,
    pub temperature: f32,
    pub top_p: f32,
    pub top_k: i32,
    pub min_p: f32,
    pub repetition_penalty: Option<f32>,
    pub repetition_context_size: usize,
    pub prefill_step_size: usize,
    pub seed: Option<u64>,
    /// Rust-port addition: mask every vocabulary entry that would emit CJK text
    /// ([`script_guard`]); set it for ru/en output (Qwen-family code-switching).
    pub suppress_cjk: bool,
}

impl Default for GenerateParameters {
    fn default() -> Self {
        GenerateParameters {
            max_tokens: None,
            max_kv_size: None,
            kv_bits: None,
            kv_group_size: 64,
            quantized_kv_start: 0,
            temperature: 0.6,
            top_p: 1.0,
            top_k: 0,
            min_p: 0.0,
            repetition_penalty: None,
            repetition_context_size: 20,
            prefill_step_size: 512,
            seed: None,
            suppress_cjk: false,
        }
    }
}

/// Errors of loading / generation / download.
#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("{0}")]
    Mlx(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    Tokenizer(String),
    #[error("{0}")]
    Template(String),
    /// `TokenizerError.missingChatTemplate`.
    #[error("This tokenizer does not have a chat template.")]
    MissingChatTemplate,
    /// `URLError(.badServerResponse)` (`localizedDescription` of a bare URLError).
    #[error("The operation couldn’t be completed. (NSURLErrorDomain error -1011.)")]
    BadServerResponse,
    #[error("{0}")]
    Http(String),
    #[error("cancelled")]
    Cancelled,
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// MLX could not allocate (model or KV cache does not fit).
    #[error("out of memory: {0}")]
    OutOfMemory(String),
    /// Grammar-constrained decoding reached a state with no allowed token (a bug, never expected).
    #[error("grammar: {0}")]
    Grammar(String),
    /// `ModelHost` has no model loaded.
    #[error("no local model loaded")]
    NotLoaded,
}

impl From<kit_mlx::Error> for LlmError {
    fn from(e: kit_mlx::Error) -> Self {
        let lower = e.0.to_ascii_lowercase();
        if lower.contains("out of memory") || lower.contains("failed to allocate") || lower.contains("insufficient memory") {
            LlmError::OutOfMemory(e.0)
        } else {
            LlmError::Mlx(e.0)
        }
    }
}
