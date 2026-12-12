//! Provider-agnostic engine interface (specs/02 R2, ARCHITECTURE §6.9). One loop drives every engine:
//! local (kit-llm, feature `local`), DeepSeek / GLM (kit-cloud) and [`FakeProvider`]
//! (scripted, for UI tests and deterministic eval checks).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use kit_platform::http::CancelToken;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use sage_tools::ToolCall;

use crate::engine::EngineRef;
use crate::error::AgentError;

pub mod cloud;
pub mod engines;
pub mod fake;
#[cfg(feature = "local")]
pub mod local;

pub use cloud::CloudChatProvider;
pub use engines::EngineProviders;
pub use fake::{FakeProvider, FakeStep, ProviderScript};
#[cfg(feature = "local")]
pub use local::LocalProvider;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MsgRole {
    System,
    User,
    Assistant,
    Tool,
}

/// One message of the real multi-turn conversation (R3): system / user / assistant (+ tool calls) /
/// tool results. Providers map it to their native format (OpenAI messages, chat templates).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatMsg {
    pub role: MsgRole,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Tool name on `Tool` messages (templates that render `name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Provider reasoning to pass back (DeepSeek thinking mode requires `reasoning_content`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
}

impl ChatMsg {
    pub fn system(s: impl Into<String>) -> Self {
        Self::plain(MsgRole::System, s.into())
    }
    pub fn user(s: impl Into<String>) -> Self {
        Self::plain(MsgRole::User, s.into())
    }
    pub fn assistant(s: impl Into<String>) -> Self {
        Self::plain(MsgRole::Assistant, s.into())
    }
    pub fn assistant_calls(text: impl Into<String>, calls: Vec<ToolCall>) -> Self {
        ChatMsg { tool_calls: calls, ..Self::plain(MsgRole::Assistant, text.into()) }
    }
    pub fn tool(call: &ToolCall, result: impl Into<String>) -> Self {
        ChatMsg {
            tool_call_id: Some(call.id.clone()),
            name: Some(call.name.clone()),
            ..Self::plain(MsgRole::Tool, result.into())
        }
    }
    fn plain(role: MsgRole, content: String) -> Self {
        ChatMsg { role, content, tool_calls: Vec::new(), tool_call_id: None, name: None, reasoning: None }
    }
}

/// A tool definition as the provider renders it (from `sage_tools::ToolSpec`: one-line `summary`
/// for small models, full `description` for cloud).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments.
    pub parameters: Value,
    /// Argument names that are vault paths (grammar path trie on local models).
    #[serde(default)]
    pub path_params: Vec<String>,
    /// Argument names that are NEW vault paths (existing folder prefix + new leaf).
    #[serde(default)]
    pub new_path_params: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolChoice {
    #[default]
    Auto,
    /// Tools listed for context but calls not allowed (forced final answer).
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProviderRequest {
    pub messages: Vec<ChatMsg>,
    pub tools: Vec<ToolDef>,
    pub tool_choice: ToolChoice,
    pub temperature: f32,
    pub top_p: f32,
    /// ≥ 2048 whenever write tools are exposed (R14).
    pub max_tokens: u32,
    /// «Думать дольше» (cloud only; decision 5).
    pub think: bool,
    pub seed: Option<u64>,
    /// Existing vault-relative paths in scope (folders end with '/'), for the local grammar's path trie.
    pub path_candidates: Option<Arc<Vec<String>>>,
}

/// Streamed provider output. Text may contain protocol leaks; the runtime sanitizes it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderEvent {
    Text(String),
    Reasoning(String),
    ToolCallStarted { index: u32, name: String },
    ToolCall(ToolCall),
    /// A call the provider could not parse (truncated JSON, bad markup) → one repair round.
    Malformed(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    #[default]
    Stop,
    ToolCalls,
    /// Output token limit hit (a call may be truncated → repair).
    Length,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    /// Prompt tokens served from a prefix cache (local KV reuse / cloud cache hits).
    pub reused_tokens: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Finish {
    pub reason: FinishReason,
    pub usage: Option<Usage>,
    /// Time to the first streamed event of this call.
    pub ttft: Option<Duration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caps {
    /// Native tool calling (OpenAI `tools` / chat-template tools).
    pub native_tools: bool,
    /// Grammar-constrained calls (local).
    pub grammar: bool,
    /// Streams reasoning.
    pub reasoning: bool,
    /// Context window the runtime budgets against.
    pub context_tokens: u32,
    /// 2–9B local model: short prompt + few-shot, pre-routing, per-step tool subsets (R17/R18).
    pub small_model: bool,
}

pub trait Provider: Send + Sync {
    fn engine(&self) -> EngineRef;
    fn caps(&self) -> Caps;
    /// Blocking; runs on the turn's worker thread. Cancel → `Err(AgentError::Cancelled)`.
    fn stream(
        &self,
        req: ProviderRequest,
        cancel: &CancelToken,
        on: &mut dyn FnMut(ProviderEvent),
    ) -> Result<Finish, AgentError>;
}

/// Where the agent gets its engine for each turn. Resolved at turn start, so a switch applies to the
/// NEXT request and never interrupts a running answer (R22). W10's `EngineStore` + `ModelsService`
/// implement this in the app; tests and eval use [`StaticProviders`].
pub trait ProviderSource: Send + Sync {
    /// The selected engine. Cloud without a key → `NeedsKey`, missing model → `ModelNotDownloaded`,
    /// nothing at all → `NoModel` — never silently another engine.
    fn current(&self) -> Result<Arc<dyn Provider>, AgentError>;
    /// The local engine for «Ответить локально» after a cloud error.
    fn local(&self) -> Result<Arc<dyn Provider>, AgentError>;
    /// A specific engine («regenerate with another engine»). Default: the current provider when it is
    /// that engine, the local one for `Local`, else `NeedsKey` for a cloud engine.
    fn for_engine(&self, e: crate::engine::AiEngine) -> Result<Arc<dyn Provider>, AgentError> {
        let cur = self.current();
        if let Ok(p) = &cur
            && p.engine().engine == e
        {
            return cur;
        }
        match e {
            crate::engine::AiEngine::Local => self.local(),
            other => Err(other.cloud().map(AgentError::NeedsKey).unwrap_or(AgentError::NoModel)),
        }
    }
}

/// A fixed (switchable) provider pair.
pub struct StaticProviders {
    current: Mutex<Arc<dyn Provider>>,
    local: Mutex<Option<Arc<dyn Provider>>>,
}

impl StaticProviders {
    pub fn new(current: Arc<dyn Provider>) -> Arc<StaticProviders> {
        Arc::new(StaticProviders { current: Mutex::new(current), local: Mutex::new(None) })
    }
    pub fn with_local(current: Arc<dyn Provider>, local: Arc<dyn Provider>) -> Arc<StaticProviders> {
        Arc::new(StaticProviders { current: Mutex::new(current), local: Mutex::new(Some(local)) })
    }
    /// Engine switch (applies to the next turn).
    pub fn set_current(&self, p: Arc<dyn Provider>) {
        *self.current.lock().unwrap() = p;
    }
    pub fn set_local(&self, p: Option<Arc<dyn Provider>>) {
        *self.local.lock().unwrap() = p;
    }
}

impl ProviderSource for StaticProviders {
    fn current(&self) -> Result<Arc<dyn Provider>, AgentError> {
        Ok(self.current.lock().unwrap().clone())
    }
    fn local(&self) -> Result<Arc<dyn Provider>, AgentError> {
        self.local.lock().unwrap().clone().ok_or(AgentError::NoModel)
    }
}
