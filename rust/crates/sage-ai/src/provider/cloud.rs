//! DeepSeek / GLM provider over `kit_cloud::CloudClient::chat_stream_tools` (specs/02 R13): native
//! OpenAI tools, streamed text / reasoning / tool-call deltas, DSML leaks converted to calls inside
//! kit-cloud, typed errors (fail once per turn, never a silent fallback; cancel is never an error).

use std::time::Instant;

use kit_cloud::{
    ChatError, ChatRequest, CloudClient, CloudCredential, CloudEvent, CloudMessage, CloudProvider, CloudRole, CloudToolCall,
    StreamTimeouts, ToolCallAccumulator,
};
use kit_platform::http::CancelToken;
use serde_json::{Value, json};

use super::{Caps, ChatMsg, Finish, FinishReason, MsgRole, Provider, ProviderEvent, ProviderRequest, ToolCall, ToolChoice, Usage};
use crate::engine::{AiEngine, EngineRef};
use crate::error::AgentError;

/// Context window budgeted for cloud models (DeepSeek V3.x/V4 and GLM-4.x serve ≥ 128k).
pub const CLOUD_CONTEXT_TOKENS: u32 = 128_000;

pub struct CloudChatProvider {
    client: CloudClient,
    cred: CloudCredential,
    model: String,
    think_longer: bool,
    context_tokens: u32,
    timeouts: StreamTimeouts,
}

impl CloudChatProvider {
    /// `client`: `CloudClient::default()` in the app (or `with_endpoints(CloudEndpoints::from_env("SAGE_CLOUD_BASE"))`),
    /// a mock server's client in tests/eval. `model` = the concrete model id (auto already resolved).
    pub fn new(client: CloudClient, cred: CloudCredential, model: impl Into<String>, think_longer: bool) -> CloudChatProvider {
        CloudChatProvider {
            client,
            cred,
            model: model.into(),
            think_longer,
            context_tokens: CLOUD_CONTEXT_TOKENS,
            timeouts: StreamTimeouts::DEFAULT,
        }
    }

    pub fn with_context_tokens(mut self, n: u32) -> Self {
        self.context_tokens = n;
        self
    }

    /// Stream deadlines (default [`StreamTimeouts::DEFAULT`]; tests shorten them).
    pub fn with_timeouts(mut self, t: StreamTimeouts) -> Self {
        self.timeouts = t;
        self
    }

    pub fn provider(&self) -> CloudProvider {
        self.cred.provider
    }
}

/// `ChatError` → typed agent error (R15, specs/06 §9): every class says what went wrong.
pub fn map_error(p: CloudProvider, e: ChatError) -> AgentError {
    match e {
        ChatError::Cancelled => AgentError::Cancelled,
        ChatError::Auth(_) => AgentError::CloudAuth(p),
        ChatError::Quota(_) => AgentError::CloudQuota(p),
        ChatError::RateLimited { .. } => AgentError::CloudRateLimited(p),
        ChatError::Unreachable(_) => AgentError::CloudUnreachable(p),
        ChatError::Timeout(_) => AgentError::CloudTimeout(p),
        ChatError::ContextTooLong(_) => AgentError::CloudContextTooLong(p),
        // 5xx, an unclassified `{"error":…}` chunk mid-stream (status 0), a malformed response:
        // the provider's side failed, not the user's network.
        ChatError::Server(code, _) if code == 0 || code >= 500 => AgentError::CloudServer(p),
        ChatError::Decode(_) => AgentError::CloudServer(p),
        // Other 4xx (unknown model, invalid parameter): the provider refused; keep the API's text.
        other @ ChatError::Server(..) => AgentError::CloudRequest(p, other.to_string()),
    }
}

/// Abnormal stream end (`CloudEvent::Abort` finish reason) → typed agent error.
pub fn abort_error(p: CloudProvider, reason: &str) -> AgentError {
    match reason {
        "sensitive" => AgentError::CloudContentFilter(p),
        "model_context_window_exceeded" => AgentError::CloudContextTooLong(p),
        // GLM `network_error` (its inference backend), DeepSeek `insufficient_system_resource`.
        _ => AgentError::CloudServer(p),
    }
}

fn to_cloud(m: &ChatMsg) -> CloudMessage {
    let role = match m.role {
        MsgRole::System => CloudRole::System,
        MsgRole::User => CloudRole::User,
        MsgRole::Assistant => CloudRole::Assistant,
        MsgRole::Tool => CloudRole::Tool,
    };
    let mut c = CloudMessage::user(m.content.clone());
    c.role = role;
    c.reasoning_content = m.reasoning.clone();
    c.tool_call_id = m.tool_call_id.clone();
    c.tool_calls = m
        .tool_calls
        .iter()
        .map(|t| CloudToolCall { id: t.id.clone(), name: t.name.clone(), arguments: t.args.to_string() })
        .collect();
    c
}

impl Provider for CloudChatProvider {
    fn engine(&self) -> EngineRef {
        EngineRef {
            engine: AiEngine::from_cloud(self.cred.provider),
            model: self.model.clone(),
            display: format!("{} · {}", self.cred.provider.display_name(), self.model),
        }
    }

    fn caps(&self) -> Caps {
        Caps { native_tools: true, grammar: false, reasoning: true, context_tokens: self.context_tokens, small_model: false }
    }

    fn stream(&self, req: ProviderRequest, cancel: &CancelToken, on: &mut dyn FnMut(ProviderEvent)) -> Result<Finish, AgentError> {
        let start = Instant::now();
        let p = self.cred.provider;
        let mut creq = ChatRequest::new(self.model.clone(), req.messages.iter().map(to_cloud).collect());
        creq.tools = req
            .tools
            .iter()
            .map(|t| json!({"type": "function", "function": {"name": t.name, "description": t.description, "parameters": t.parameters}}))
            .collect();
        creq.tool_choice = match req.tool_choice {
            ToolChoice::Auto => kit_cloud::ToolChoice::Auto,
            ToolChoice::None => kit_cloud::ToolChoice::None,
        };
        creq.thinking = req.think || self.think_longer;
        creq.max_tokens = req.max_tokens;
        creq.temperature = req.temperature;
        creq.timeouts = self.timeouts;

        let mut acc = ToolCallAccumulator::default();
        let mut ttft = None;
        let mut finish = None;
        let mut usage = None;
        let mut aborted = None;
        self.client
            .chat_stream_tools(&self.cred, &creq, cancel, &mut |ev| {
                if ttft.is_none() && !matches!(ev, CloudEvent::Done { .. }) {
                    ttft = Some(start.elapsed());
                }
                if let Some((index, name)) = acc.push(&ev) {
                    on(ProviderEvent::ToolCallStarted { index, name });
                }
                match ev {
                    CloudEvent::Text(t) => on(ProviderEvent::Text(t)),
                    CloudEvent::Reasoning(r) => on(ProviderEvent::Reasoning(r)),
                    CloudEvent::ToolCallDelta { .. } => {}
                    CloudEvent::Done { finish: f, usage: u } => {
                        finish = Some(f);
                        usage = u;
                    }
                    CloudEvent::Abort(reason) => aborted = Some(reason),
                }
            })
            .map_err(|e| {
                if !matches!(e, ChatError::Cancelled) {
                    kit_platform::log::Logger::new("agent").error(&format!("{} request failed: {e}", p.display_name()));
                }
                map_error(p, e)
            })?;
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        if let Some(reason) = aborted {
            kit_platform::log::Logger::new("agent").error(&format!("{} stream aborted: {reason}", p.display_name()));
            return Err(abort_error(p, &reason));
        }
        if finish == Some(kit_cloud::FinishReason::ContentFilter) {
            return Err(AgentError::CloudContentFilter(p));
        }
        for c in acc.finish() {
            match c.arguments_json() {
                Ok(args) => {
                    let args = if args.is_null() { Value::Object(Default::default()) } else { args };
                    on(ProviderEvent::ToolCall(ToolCall { id: c.id, name: c.name, args }));
                }
                Err(e) => on(ProviderEvent::Malformed(format!("{}: invalid JSON arguments ({e})", c.name))),
            }
        }
        let reason = match finish {
            Some(kit_cloud::FinishReason::ToolCalls) => FinishReason::ToolCalls,
            Some(kit_cloud::FinishReason::Length) => FinishReason::Length,
            _ => FinishReason::Stop,
        };
        Ok(Finish {
            reason,
            usage: usage.map(|u| Usage { prompt_tokens: u.prompt_tokens, completion_tokens: u.completion_tokens, reused_tokens: u.cached_tokens }),
            ttft,
        })
    }
}
