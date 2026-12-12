//! Local provider over kit-llm's resident `ModelHost` (specs/02 R14, R16–R18): native tool format via
//! the model's chat template with `tools`, streaming tool-call parser (no markup reaches the text),
//! grammar-constrained calls with the vault path trie, prefix cache across agent steps, CJK guard on.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use kit_llm::{CallPolicy, GenFinish, GenRequest, GrammarOpts, LlmError, ModelHost, ParseEvent, PathTrie};
use kit_platform::http::CancelToken;
use serde_json::Value;

use super::{Caps, ChatMsg, Finish, FinishReason, MsgRole, Provider, ProviderEvent, ProviderRequest, ToolCall, ToolChoice, Usage};
use crate::engine::{AiEngine, EngineRef};
use crate::error::AgentError;
use crate::models::ModelSpec;

/// Path candidates of the turn and the trie built from them.
type TrieSlot = Option<(Arc<Vec<String>>, Arc<PathTrie>)>;

pub struct LocalProvider {
    host: ModelHost,
    spec: &'static ModelSpec,
    dir: PathBuf,
    /// The turn passes one `Arc` of path candidates to every step; the trie built from it is reused
    /// (kit-llm's grammar cache keys on the trie `Arc`).
    trie: Mutex<TrieSlot>,
}

impl LocalProvider {
    pub fn new(host: ModelHost, spec: &'static ModelSpec, dir: PathBuf) -> LocalProvider {
        LocalProvider { host, spec, dir, trie: Mutex::new(None) }
    }

    fn trie_for(&self, paths: &Arc<Vec<String>>) -> Arc<PathTrie> {
        let mut slot = self.trie.lock().unwrap();
        if let Some((p, t)) = slot.as_ref()
            && Arc::ptr_eq(p, paths)
        {
            return t.clone();
        }
        let t = Arc::new(PathTrie::new(paths.iter()));
        *slot = Some((paths.clone(), t.clone()));
        t
    }
}

fn to_llm(m: &ChatMsg) -> kit_llm::ChatMessage {
    let role = match m.role {
        MsgRole::System => kit_llm::Role::System,
        MsgRole::User => kit_llm::Role::User,
        MsgRole::Assistant => kit_llm::Role::Assistant,
        MsgRole::Tool => kit_llm::Role::Tool,
    };
    let mut c = kit_llm::ChatMessage::new(role, m.content.clone());
    c.tool_call_id = m.tool_call_id.clone();
    c.name = m.name.clone();
    c.reasoning = m.reasoning.clone();
    c.tool_calls = m
        .tool_calls
        .iter()
        .map(|t| kit_llm::ToolCall {
            id: t.id.clone(),
            name: t.name.clone(),
            arguments: t.args.as_object().cloned().unwrap_or_default(),
        })
        .collect();
    c
}

fn map_error(e: LlmError) -> AgentError {
    match e {
        LlmError::Cancelled => AgentError::Cancelled,
        LlmError::OutOfMemory(_) => AgentError::OutOfMemory,
        other => AgentError::LoadFailed(other.to_string()),
    }
}

impl Provider for LocalProvider {
    fn engine(&self) -> EngineRef {
        EngineRef { engine: AiEngine::Local, model: self.spec.id.to_string(), display: format!("На Mac · {}", self.spec.name) }
    }

    fn caps(&self) -> Caps {
        Caps { native_tools: true, grammar: true, reasoning: false, context_tokens: self.spec.context_tokens, small_model: true }
    }

    fn stream(&self, req: ProviderRequest, cancel: &CancelToken, on: &mut dyn FnMut(ProviderEvent)) -> Result<Finish, AgentError> {
        self.host
            .ensure_loaded(&kit_llm::ModelSpec { id: self.spec.id.to_string(), dir: self.dir.clone() })
            .map_err(map_error)?;
        let tools: Vec<kit_llm::ToolDef> = req
            .tools
            .iter()
            .map(|t| {
                let mut d = kit_llm::ToolDef::new(t.name.clone(), t.description.clone(), t.parameters.clone());
                d.path_params = t.path_params.clone();
                d.new_path_params = t.new_path_params.clone();
                d
            })
            .collect();
        let policy = match req.tool_choice {
            ToolChoice::Auto => CallPolicy::Auto,
            ToolChoice::None => CallPolicy::None,
        };
        let paths = req.path_candidates.as_ref().map(|p| self.trie_for(p));
        let greq = GenRequest {
            messages: req.messages.iter().map(to_llm).collect(),
            tools,
            grammar: Some(GrammarOpts { policy, paths }),
            // ≥ 2048 whenever write tools are exposed (R14).
            max_tokens: req.max_tokens.max(2048),
            temperature: req.temperature,
            top_p: req.top_p,
            enable_thinking: req.think,
            cjk_guard: true,
            seed: req.seed,
        };
        let stats = self
            .host
            .generate(greq, cancel, &mut |ev| match ev {
                ParseEvent::Text(t) => on(ProviderEvent::Text(t)),
                ParseEvent::Reasoning(r) => on(ProviderEvent::Reasoning(r)),
                ParseEvent::CallStart { index, name } => on(ProviderEvent::ToolCallStarted { index, name }),
                ParseEvent::Call(c) => on(ProviderEvent::ToolCall(ToolCall { id: c.id, name: c.name, args: Value::Object(c.arguments) })),
                ParseEvent::Malformed(raw) => on(ProviderEvent::Malformed(raw)),
            })
            .map_err(map_error)?;
        let reason = match stats.finish {
            GenFinish::Cancelled => return Err(AgentError::Cancelled),
            GenFinish::ToolCalls => FinishReason::ToolCalls,
            GenFinish::Length => FinishReason::Length,
            GenFinish::Stop => FinishReason::Stop,
        };
        Ok(Finish {
            reason,
            usage: Some(Usage {
                prompt_tokens: stats.prompt_tokens as u32,
                completion_tokens: stats.generated_tokens as u32,
                reused_tokens: stats.reused_tokens as u32,
            }),
            ttft: Some(stats.ttft),
        })
    }
}
