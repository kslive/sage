//! Agent chat path: streamed chat completions with native tool calling for DeepSeek and GLM
//! ([`CloudClient::chat_stream_tools`]). Text, reasoning and tool-call deltas arrive as
//! [`CloudEvent`]s while the SSE stream is read; DSML leaks in `content` are turned into tool calls
//! ([`crate::dsml`]); failures are typed ([`ChatError`]); three deadlines ([`StreamTimeouts`])
//! replace the 300 s session timeout of the 1.x client.
//!
//! Request shape per provider (docs: api-docs.deepseek.com/guides/thinking_mode,
//! docs.z.ai/api-reference/llm/chat-completion):
//! * DeepSeek: `thinking:{type:"disabled"}` unless [`ChatRequest::thinking`] («Думать дольше») →
//!   `thinking:{type:"enabled"}` + `reasoning_effort:"high"`; `tool_choice` auto/none/required/
//!   function; `stream_options.include_usage`. In thinking mode with tools every assistant message
//!   carries `reasoning_content` (empty string when there was none — the API rejects the request
//!   otherwise).
//! * GLM: `tool_choice:"auto"` only (`None` drops the tools); `tool_stream:true` on GLM-4.6+ so
//!   arguments stream; GLM-5.3+ cannot disable thinking → `reasoning_effort` low/high, older
//!   models → `thinking:{type:disabled|enabled}`; GLM-5.3+ get [`GLM_STREAM_REASONING_ALLOWANCE`]
//!   extra `max_tokens` (reasoning counts against it); `Accept-Language: en-US,en`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use kit_platform::http::{self, CancelToken, HttpError, Request};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::client::{CloudClient, CloudCredential, CloudEndpoints, GLM_STREAM_REASONING_ALLOWANCE, glm_thinking_mandatory};
use crate::dsml::DsmlFilter;
use crate::error::{ChatError, TimeoutKind, classify_error, retry_after};
use crate::provider::CloudProvider;

// ---------------------------------------------------------------------------------------------
// Request

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CloudRole {
    System,
    #[default]
    User,
    Assistant,
    Tool,
}

/// A complete tool call (OpenAI shape): `arguments` is the JSON object as a string, exactly as
/// the model produced it (pass it back verbatim in history).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

impl CloudToolCall {
    /// Parsed arguments (`""` → `{}`).
    pub fn arguments_json(&self) -> Result<Value, serde_json::Error> {
        if self.arguments.trim().is_empty() { Ok(json!({})) } else { serde_json::from_str(&self.arguments) }
    }
}

/// One history message. Assistant messages carry their `tool_calls` and `reasoning_content`;
/// tool results carry `tool_call_id`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudMessage {
    pub role: CloudRole,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<CloudToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl CloudMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self { role: CloudRole::System, content: content.into(), ..Default::default() }
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self { role: CloudRole::User, content: content.into(), ..Default::default() }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self { role: CloudRole::Assistant, content: content.into(), ..Default::default() }
    }
    pub fn tool(call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self { role: CloudRole::Tool, content: content.into(), tool_call_id: Some(call_id.into()), ..Default::default() }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ToolChoice {
    #[default]
    Auto,
    /// Do not call tools this step (GLM: the tools are not sent).
    None,
    /// Must call some tool (DeepSeek; GLM falls back to `auto`).
    Required,
    /// Must call this tool (DeepSeek; GLM falls back to `auto`).
    Function(String),
}

/// Stream deadlines. Each fires at most once per call and ends it with
/// [`ChatError::Timeout`]; whether to retry is the caller's policy (Sage: fail once per turn).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamTimeouts {
    /// Request sent → response head.
    pub connect: Duration,
    /// Response head → first text / reasoning / tool-call delta (keep-alive comments don't count).
    pub first_token: Duration,
    /// Longest gap between deltas once the answer started.
    pub idle: Duration,
}

impl StreamTimeouts {
    pub const DEFAULT: StreamTimeouts = StreamTimeouts {
        connect: Duration::from_secs(15),
        first_token: Duration::from_secs(60),
        idle: Duration::from_secs(30),
    };
}

impl Default for StreamTimeouts {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<CloudMessage>,
    /// Tool definitions: OpenAI shape `{"type":"function","function":{name,description,parameters}}`
    /// or bare `{name, description, parameters | inputSchema}` (MCP shape, wrapped on send).
    pub tools: Vec<Value>,
    pub tool_choice: ToolChoice,
    /// «Думать дольше»: provider reasoning on (off by default).
    pub thinking: bool,
    pub max_tokens: u32,
    pub temperature: f32,
    pub timeouts: StreamTimeouts,
}

impl ChatRequest {
    /// No tools, `tool_choice` auto, thinking off, 4096 max tokens, temperature 0.3, default timeouts.
    pub fn new(model: impl Into<String>, messages: Vec<CloudMessage>) -> Self {
        Self {
            model: model.into(),
            messages,
            tools: vec![],
            tool_choice: ToolChoice::Auto,
            thinking: false,
            max_tokens: 4096,
            temperature: 0.3,
            timeouts: StreamTimeouts::DEFAULT,
        }
    }
}

fn wrap_tool(t: &Value) -> Value {
    if t.get("type").and_then(Value::as_str) == Some("function") && t.get("function").is_some() {
        return t.clone();
    }
    let params = t
        .get("parameters")
        .or_else(|| t.get("inputSchema"))
        .or_else(|| t.get("input_schema"))
        .cloned()
        .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
    json!({"type": "function", "function": {
        "name": t.get("name").cloned().unwrap_or(Value::Null),
        "description": t.get("description").cloned().unwrap_or_else(|| json!("")),
        "parameters": params,
    }})
}

/// `glm-<major>.<minor>` ≥ 4.6 → supports `tool_stream`.
fn glm_tool_stream(model: &str) -> bool {
    let l = model.to_ascii_lowercase();
    let Some(rest) = l.strip_prefix("glm-") else { return false };
    let ver: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let mut it = ver.split('.');
    let major: u32 = it.next().and_then(|m| m.parse().ok()).unwrap_or(0);
    let minor: u32 = it.next().and_then(|m| m.parse().ok()).unwrap_or(0);
    (major, minor) >= (4, 6)
}

fn message_json(provider: CloudProvider, m: &CloudMessage, pass_reasoning: bool) -> Value {
    let mut v = json!({"role": m.role});
    match m.role {
        CloudRole::Assistant => {
            v["content"] =
                if m.content.is_empty() && !m.tool_calls.is_empty() { Value::Null } else { json!(m.content) };
            if !m.tool_calls.is_empty() {
                v["tool_calls"] = m
                    .tool_calls
                    .iter()
                    .map(|c| {
                        let args = if c.arguments.trim().is_empty() { "{}" } else { c.arguments.as_str() };
                        json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": args}})
                    })
                    .collect();
            }
            if pass_reasoning {
                match (provider, &m.reasoning_content) {
                    // DeepSeek thinking + tools: required on every assistant message, "" allowed.
                    (CloudProvider::DeepSeek, r) => v["reasoning_content"] = json!(r.clone().unwrap_or_default()),
                    (CloudProvider::Glm, Some(r)) if !r.is_empty() => v["reasoning_content"] = json!(r),
                    (CloudProvider::Glm, _) => {}
                }
            }
        }
        CloudRole::Tool => {
            v["content"] = json!(m.content);
            v["tool_call_id"] = json!(m.tool_call_id.clone().unwrap_or_default());
        }
        CloudRole::System | CloudRole::User => v["content"] = json!(m.content),
    }
    v
}

/// The JSON body [`CloudClient::chat_stream_tools`] sends (public for tests and request logs).
pub fn request_body(provider: CloudProvider, req: &ChatRequest) -> Value {
    let send_tools = !req.tools.is_empty() && !(provider == CloudProvider::Glm && req.tool_choice == ToolChoice::None);
    let pass_reasoning = req.thinking;
    let mut v = json!({
        "model": req.model,
        "messages": req.messages.iter().map(|m| message_json(provider, m, pass_reasoning)).collect::<Vec<_>>(),
        "stream": true,
        "max_tokens": req.max_tokens,
        "temperature": req.temperature,
    });
    if send_tools {
        v["tools"] = req.tools.iter().map(wrap_tool).collect();
    }
    match provider {
        CloudProvider::DeepSeek => {
            v["stream_options"] = json!({"include_usage": true});
            if req.thinking {
                v["thinking"] = json!({"type": "enabled"});
                v["reasoning_effort"] = json!("high");
            } else {
                v["thinking"] = json!({"type": "disabled"});
            }
            if send_tools {
                v["tool_choice"] = match &req.tool_choice {
                    ToolChoice::Auto => json!("auto"),
                    ToolChoice::None => json!("none"),
                    ToolChoice::Required => json!("required"),
                    ToolChoice::Function(name) => json!({"type": "function", "function": {"name": name}}),
                };
            }
        }
        CloudProvider::Glm => {
            if glm_thinking_mandatory(&req.model) {
                v["reasoning_effort"] = json!(if req.thinking { "high" } else { "low" });
                v["max_tokens"] = json!(req.max_tokens + GLM_STREAM_REASONING_ALLOWANCE);
            } else {
                v["thinking"] = json!({"type": if req.thinking { "enabled" } else { "disabled" }});
            }
            if send_tools {
                v["tool_choice"] = json!("auto");
                if glm_tool_stream(&req.model) {
                    v["tool_stream"] = json!(true);
                }
            }
        }
    }
    v
}

// ---------------------------------------------------------------------------------------------
// Events

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    ContentFilter,
    Other(String),
}

impl FinishReason {
    fn parse(s: &str) -> Self {
        match s {
            "stop" => FinishReason::Stop,
            "length" => FinishReason::Length,
            "tool_calls" | "function_call" => FinishReason::ToolCalls,
            "content_filter" => FinishReason::ContentFilter,
            o => FinishReason::Other(o.to_string()),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    /// Prompt tokens served from the provider's cache (DeepSeek `prompt_cache_hit_tokens`,
    /// GLM `prompt_tokens_details.cached_tokens`).
    pub cached_tokens: u32,
    /// `completion_tokens_details.reasoning_tokens` when reported.
    pub reasoning_tokens: u32,
}

impl Usage {
    fn from_value(u: &Value) -> Usage {
        let n = |v: Option<&Value>| v.and_then(Value::as_u64).unwrap_or(0) as u32;
        Usage {
            prompt_tokens: n(u.get("prompt_tokens")),
            completion_tokens: n(u.get("completion_tokens")),
            cached_tokens: n(u.get("prompt_cache_hit_tokens").or_else(|| u.pointer("/prompt_tokens_details/cached_tokens"))),
            reasoning_tokens: n(u.pointer("/completion_tokens_details/reasoning_tokens")),
        }
    }
}

/// One streamed event. Tool calls arrive as deltas keyed by `index` (parallel calls interleave);
/// `id` and `name` come once, `args_fragment`s concatenate to the JSON arguments
/// ([`ToolCallAccumulator`]). DSML leaks arrive as complete deltas after the native ones.
/// A stream ends with exactly one `Done` or `Abort`, or with an `Err`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum CloudEvent {
    Text(String),
    Reasoning(String),
    ToolCallDelta { index: u32, id: Option<String>, name: Option<String>, args_fragment: String },
    Done { finish: FinishReason, usage: Option<Usage> },
    /// GLM `finish_reason` `sensitive` / `network_error` / `model_context_window_exceeded`,
    /// DeepSeek `insufficient_system_resource`: the stream failed mid-answer; the text so far is
    /// not a valid answer.
    Abort(String),
}

/// Assembles [`CloudEvent::ToolCallDelta`]s into complete calls.
#[derive(Clone, Debug, Default)]
pub struct ToolCallAccumulator {
    calls: BTreeMap<u32, (Option<String>, Option<String>, String)>,
}

impl ToolCallAccumulator {
    /// Feeds an event; returns `(index, name)` the first time a call's name is known (the UI chip).
    pub fn push(&mut self, ev: &CloudEvent) -> Option<(u32, String)> {
        let CloudEvent::ToolCallDelta { index, id, name, args_fragment } = ev else { return None };
        let e = self.calls.entry(*index).or_default();
        if e.0.is_none() {
            e.0 = id.clone();
        }
        e.2.push_str(args_fragment);
        if e.1.is_none()
            && let Some(n) = name
        {
            e.1 = Some(n.clone());
            return Some((*index, n.clone()));
        }
        None
    }

    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    /// Complete calls in index order; nameless entries dropped, missing ids → `call_<index>`,
    /// empty arguments → `{}`.
    pub fn finish(&self) -> Vec<CloudToolCall> {
        self.calls
            .iter()
            .filter_map(|(i, (id, name, args))| {
                Some(CloudToolCall {
                    id: id.clone().unwrap_or_else(|| format!("call_{i}")),
                    name: name.clone()?,
                    arguments: if args.trim().is_empty() { "{}".into() } else { args.clone() },
                })
            })
            .collect()
    }
}

/// Collects one streamed step into the assistant message to append to history (with
/// `reasoning_content`, which DeepSeek requires back in thinking mode).
#[derive(Clone, Debug, Default)]
pub struct TurnCollector {
    pub text: String,
    pub reasoning: String,
    pub calls: ToolCallAccumulator,
    pub finish: Option<FinishReason>,
    pub usage: Option<Usage>,
    pub aborted: Option<String>,
}

impl TurnCollector {
    pub fn push(&mut self, ev: &CloudEvent) {
        match ev {
            CloudEvent::Text(t) => self.text.push_str(t),
            CloudEvent::Reasoning(r) => self.reasoning.push_str(r),
            CloudEvent::ToolCallDelta { .. } => {
                self.calls.push(ev);
            }
            CloudEvent::Done { finish, usage } => {
                self.finish = Some(finish.clone());
                self.usage = *usage;
            }
            CloudEvent::Abort(r) => self.aborted = Some(r.clone()),
        }
    }

    pub fn message(&self) -> CloudMessage {
        CloudMessage {
            role: CloudRole::Assistant,
            content: self.text.clone(),
            reasoning_content: (!self.reasoning.is_empty()).then(|| self.reasoning.clone()),
            tool_calls: self.calls.finish(),
            tool_call_id: None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// SSE decoding (pure; shared by the HTTP path and fixture replay)

/// `finish_reason`s that mean the stream failed (the text so far is not a valid answer).
const ABORT_REASONS: [&str; 4] = ["sensitive", "network_error", "model_context_window_exceeded", "insufficient_system_resource"];

#[cfg(feature = "mock")]
pub(crate) fn is_abort_reason(r: &str) -> bool {
    ABORT_REASONS.contains(&r)
}

enum LineOutcome {
    Continue,
    /// `data: [DONE]`.
    Done,
    /// An abort `finish_reason`; the `Abort` event was emitted.
    Abort,
}

struct StreamState {
    dsml: DsmlFilter,
    finish: Option<FinishReason>,
    usage: Option<Usage>,
    next_index: u32,
    /// Set by `line` when the line carried a delta (deadline bookkeeping).
    progressed: bool,
}

impl StreamState {
    fn new() -> Self {
        Self { dsml: DsmlFilter::new(), finish: None, usage: None, next_index: 0, progressed: false }
    }

    fn line(&mut self, line: &str, on: &mut dyn FnMut(CloudEvent)) -> Result<LineOutcome, ChatError> {
        self.progressed = false;
        let t = line.trim();
        if t.is_empty() || t.starts_with(':') {
            return Ok(LineOutcome::Continue); // keep-alive comment
        }
        let payload = match t.strip_prefix("data:") {
            Some(p) => p.trim(),
            None if t.starts_with('{') => t, // a JSON error body on a 200 response
            None => return Ok(LineOutcome::Continue), // event: / id: / retry:
        };
        if payload == "[DONE]" {
            return Ok(LineOutcome::Done);
        }
        let v: Value = serde_json::from_str(payload).map_err(|e| ChatError::Decode(format!("{e}: {payload:.120}")))?;
        if v.get("error").is_some_and(|e| !e.is_null()) {
            return Err(classify_error(0, payload, None));
        }
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            self.usage = Some(Usage::from_value(u));
        }
        let Some(choice) = v.get("choices").and_then(Value::as_array).and_then(|c| c.first()) else {
            return Ok(LineOutcome::Continue); // usage-only chunk
        };
        let delta = choice.get("delta").or_else(|| choice.get("message")).unwrap_or(&Value::Null);
        if let Some(r) = delta.get("reasoning_content").and_then(Value::as_str).filter(|r| !r.is_empty()) {
            self.progressed = true;
            on(CloudEvent::Reasoning(r.to_string()));
        }
        if let Some(c) = delta.get("content").and_then(Value::as_str).filter(|c| !c.is_empty()) {
            self.progressed = true;
            let shown = self.dsml.push(c);
            if !shown.is_empty() {
                on(CloudEvent::Text(shown));
            }
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for (pos, tc) in calls.iter().enumerate() {
                let index = tc.get("index").and_then(Value::as_u64).unwrap_or(pos as u64) as u32;
                let id = tc.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
                let f = tc.get("function").unwrap_or(&Value::Null);
                let name = f.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
                let args_fragment = match f.get("arguments") {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(s)) => s.clone(),
                    Some(other) => other.to_string(),
                };
                if id.is_none() && name.is_none() && args_fragment.is_empty() {
                    continue;
                }
                self.progressed = true;
                self.next_index = self.next_index.max(index + 1);
                on(CloudEvent::ToolCallDelta { index, id, name, args_fragment });
            }
        }
        if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
            if ABORT_REASONS.contains(&fr) {
                on(CloudEvent::Abort(fr.to_string()));
                return Ok(LineOutcome::Abort);
            }
            self.finish = Some(FinishReason::parse(fr));
        }
        Ok(LineOutcome::Continue)
    }

    /// End of stream (`[DONE]` or EOF): flushes held text, emits DSML calls, then `Done`.
    fn end(&mut self, saw_done: bool, on: &mut dyn FnMut(CloudEvent)) -> Result<(), ChatError> {
        if self.finish.is_none() && !saw_done {
            return Err(ChatError::Unreachable("the stream ended before the answer finished".into()));
        }
        let (tail, calls) = self.dsml.finish();
        if !tail.is_empty() {
            on(CloudEvent::Text(tail));
        }
        let mut finish = self.finish.take().unwrap_or(FinishReason::Stop);
        if !calls.is_empty() {
            for (i, c) in calls.into_iter().enumerate() {
                on(CloudEvent::ToolCallDelta {
                    index: self.next_index + i as u32,
                    id: Some(c.id),
                    name: Some(c.name),
                    args_fragment: c.arguments,
                });
            }
            if finish == FinishReason::Stop {
                finish = FinishReason::ToolCalls;
            }
        }
        on(CloudEvent::Done { finish, usage: self.usage });
        Ok(())
    }
}

/// Replays a raw SSE body (recorded fixture) through the same decoder as the HTTP path.
pub fn decode_sse(body: &str, on: &mut dyn FnMut(CloudEvent)) -> Result<(), ChatError> {
    let mut st = StreamState::new();
    for line in body.lines() {
        match st.line(line, on)? {
            LineOutcome::Continue => {}
            LineOutcome::Done => return st.end(true, on),
            LineOutcome::Abort => return Ok(()),
        }
    }
    st.end(false, on)
}

// ---------------------------------------------------------------------------------------------
// Deadlines

const PHASE_CONNECT: u8 = 0;
const PHASE_FIRST: u8 = 1;
const PHASE_STREAM: u8 = 2;

/// Watchdog state shared between the reading thread and the timer thread.
struct Watch {
    t0: Instant,
    timeouts: StreamTimeouts,
    phase: AtomicU8,
    /// ms since `t0` when the current phase started / the last delta arrived.
    mark_ms: AtomicU64,
    /// 0 = none, else 1 + `TimeoutKind` index.
    fired: AtomicU8,
    stop: AtomicBool,
}

impl Watch {
    fn new(timeouts: StreamTimeouts) -> Self {
        Self {
            t0: Instant::now(),
            timeouts,
            phase: AtomicU8::new(PHASE_CONNECT),
            mark_ms: AtomicU64::new(0),
            fired: AtomicU8::new(0),
            stop: AtomicBool::new(false),
        }
    }

    fn now_ms(&self) -> u64 {
        self.t0.elapsed().as_millis() as u64
    }

    fn enter(&self, phase: u8) {
        self.mark_ms.store(self.now_ms(), Ordering::SeqCst);
        self.phase.store(phase, Ordering::SeqCst);
    }

    fn kind(phase: u8) -> TimeoutKind {
        match phase {
            PHASE_CONNECT => TimeoutKind::Connect,
            PHASE_FIRST => TimeoutKind::FirstToken,
            _ => TimeoutKind::Idle,
        }
    }

    fn fired(&self) -> Option<TimeoutKind> {
        match self.fired.load(Ordering::SeqCst) {
            0 => None,
            n => Some(Self::kind(n - 1)),
        }
    }

    /// Timer thread: propagates the caller's cancel and fires the current phase's deadline once.
    fn run(&self, outer: &CancelToken, inner: &CancelToken) {
        while !self.stop.load(Ordering::SeqCst) {
            if outer.is_cancelled() {
                inner.cancel();
                return;
            }
            let phase = self.phase.load(Ordering::SeqCst);
            let limit = match phase {
                PHASE_CONNECT => self.timeouts.connect,
                PHASE_FIRST => self.timeouts.first_token,
                _ => self.timeouts.idle,
            };
            if self.now_ms().saturating_sub(self.mark_ms.load(Ordering::SeqCst)) > limit.as_millis() as u64 {
                self.fired.store(phase + 1, Ordering::SeqCst);
                inner.cancel();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn map_http(&self, e: HttpError) -> ChatError {
        match e {
            HttpError::Cancelled => self.fired().map_or(ChatError::Cancelled, ChatError::Timeout),
            // NSURLErrorTimedOut: the URLSession's own idle timer beat ours.
            HttpError::Network { code: -1001, .. } => {
                ChatError::Timeout(self.fired().unwrap_or(Self::kind(self.phase.load(Ordering::SeqCst))))
            }
            HttpError::Network { message, .. } => ChatError::Unreachable(message),
            HttpError::Url(u) => ChatError::Unreachable(format!("bad URL: {u}")),
            other => ChatError::Unreachable(other.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Client

impl CloudEndpoints {
    /// Mock layout used by `examples/mock_server.rs` and `SAGE_CLOUD_BASE`-style overrides:
    /// `{base}/deepseek`, `{base}/glm`, `{base}/glm-cn` (the mock tells providers and GLM regions
    /// apart by the prefix, so region auto-detection works against it).
    pub fn under(base: &str) -> Self {
        let b = base.trim_end_matches('/');
        Self { deepseek: format!("{b}/deepseek"), glm_global: format!("{b}/glm"), glm_china: format!("{b}/glm-cn") }
    }

    /// [`Self::under`] the value of the app's override variable (e.g. `SAGE_CLOUD_BASE`), if set
    /// and non-empty. kit never picks the variable name itself.
    pub fn from_env(var: &str) -> Option<Self> {
        std::env::var(var).ok().filter(|v| !v.trim().is_empty()).map(|v| Self::under(v.trim()))
    }
}

fn chat_headers(cred: &CloudCredential) -> Vec<(String, String)> {
    let mut h = vec![
        ("Authorization".to_string(), format!("Bearer {}", cred.key)),
        ("Content-Type".into(), "application/json".into()),
        ("Accept".into(), "text/event-stream".into()),
    ];
    if cred.provider == CloudProvider::Glm {
        h.push(("Accept-Language".into(), "en-US,en".into()));
    }
    h
}

const MAX_ERROR_BODY: usize = 16 * 1024;

impl CloudClient {
    /// Streams one agent step with native tool calling. Events go to `on` as they arrive; the call
    /// returns after `Done` / `Abort` (`Ok`) or with a typed error. `cancel` → `Err(Cancelled)`
    /// within ~10 ms and nothing is emitted after it; a cancelled call never reports a provider
    /// error. Blocking — worker threads only.
    pub fn chat_stream_tools(
        &self,
        cred: &CloudCredential,
        req: &ChatRequest,
        cancel: &CancelToken,
        on: &mut dyn FnMut(CloudEvent),
    ) -> Result<(), ChatError> {
        if cancel.is_cancelled() {
            return Err(ChatError::Cancelled);
        }
        let body = serde_json::to_vec(&request_body(cred.provider, req)).map_err(|e| ChatError::Decode(e.to_string()))?;
        let request = Request {
            url: format!("{}/chat/completions", self.endpoints().base(cred.provider, cred.region)),
            method: "POST".into(),
            headers: chat_headers(cred),
            body: Some(body),
            // Our watchdog owns the deadlines; the URLSession keeps its 60 s idle default.
            timeout: None,
            ephemeral: true,
            ..Default::default()
        };
        let watch = Watch::new(req.timeouts);
        let inner = CancelToken::new();
        let result = std::thread::scope(|s| {
            s.spawn(|| watch.run(cancel, &inner));
            let r = Self::read_stream(request, &watch, &inner, cancel, on);
            watch.stop.store(true, Ordering::SeqCst);
            r
        });
        match result {
            Err(_) if cancel.is_cancelled() => Err(ChatError::Cancelled),
            r => r,
        }
    }

    fn read_stream(
        request: Request,
        watch: &Watch,
        inner: &CancelToken,
        cancel: &CancelToken,
        on: &mut dyn FnMut(CloudEvent),
    ) -> Result<(), ChatError> {
        let stream = http::stream_lines(request, inner).map_err(|e| watch.map_http(e))?;
        watch.enter(PHASE_FIRST);
        if !(200..300).contains(&stream.status) {
            let status = stream.status;
            let wait = retry_after(stream.header("Retry-After"));
            let mut body = String::new();
            for line in stream {
                body += &line.map_err(|e| watch.map_http(e))?;
                body.push('\n');
                if body.len() > MAX_ERROR_BODY {
                    break;
                }
            }
            return Err(classify_error(status, &body, wait));
        }
        let mut st = StreamState::new();
        let mut guarded = |ev: CloudEvent| {
            if !cancel.is_cancelled() {
                on(ev);
            }
        };
        for line in stream {
            let line = line.map_err(|e| watch.map_http(e))?;
            if cancel.is_cancelled() {
                return Err(ChatError::Cancelled);
            }
            let outcome = st.line(&line, &mut guarded)?;
            if st.progressed {
                watch.enter(PHASE_STREAM);
            }
            match outcome {
                LineOutcome::Continue => {}
                LineOutcome::Done => return st.end(true, &mut guarded),
                LineOutcome::Abort => return Ok(()),
            }
        }
        if let Some(kind) = watch.fired() {
            return Err(ChatError::Timeout(kind));
        }
        st.end(false, &mut guarded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool() -> Value {
        json!({"name": "list", "description": "List a folder", "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}}}})
    }

    #[test]
    fn deepseek_body_thinking_off_and_on() {
        let mut req = ChatRequest::new("deepseek-flash", vec![CloudMessage::system("s"), CloudMessage::user("u")]);
        req.tools = vec![tool()];
        let b = request_body(CloudProvider::DeepSeek, &req);
        assert_eq!(b["thinking"], json!({"type": "disabled"}));
        assert_eq!(b["tool_choice"], json!("auto"));
        assert_eq!(b["stream"], json!(true));
        assert_eq!(b["stream_options"], json!({"include_usage": true}));
        assert_eq!(b["tools"][0]["type"], json!("function"));
        assert_eq!(b["tools"][0]["function"]["name"], json!("list"));
        assert_eq!(b["tools"][0]["function"]["parameters"]["properties"]["path"]["type"], json!("string"));
        assert!(b.get("reasoning_effort").is_none());

        // Thinking + tools: every assistant message carries reasoning_content ("" when none).
        req.thinking = true;
        req.messages.push(CloudMessage {
            role: CloudRole::Assistant,
            content: String::new(),
            reasoning_content: None,
            tool_calls: vec![CloudToolCall { id: "call_0".into(), name: "list".into(), arguments: String::new() }],
            tool_call_id: None,
        });
        req.messages.push(CloudMessage::tool("call_0", "a.md"));
        let b = request_body(CloudProvider::DeepSeek, &req);
        assert_eq!(b["thinking"], json!({"type": "enabled"}));
        assert_eq!(b["reasoning_effort"], json!("high"));
        let a = &b["messages"][2];
        assert_eq!(a["reasoning_content"], json!(""));
        assert_eq!(a["content"], Value::Null);
        assert_eq!(a["tool_calls"][0]["function"]["arguments"], json!("{}"));
        assert_eq!(b["messages"][3], json!({"role": "tool", "content": "a.md", "tool_call_id": "call_0"}));
        assert!(b["messages"][1].get("reasoning_content").is_none());

        req.tool_choice = ToolChoice::Function("list".into());
        assert_eq!(
            request_body(CloudProvider::DeepSeek, &req)["tool_choice"],
            json!({"type": "function", "function": {"name": "list"}})
        );
    }

    #[test]
    fn glm_body_per_model_generation() {
        let mut req = ChatRequest::new("glm-4.6", vec![CloudMessage::user("u")]);
        req.tools = vec![tool()];
        req.tool_choice = ToolChoice::Required;
        let b = request_body(CloudProvider::Glm, &req);
        assert_eq!(b["thinking"], json!({"type": "disabled"}));
        assert_eq!(b["tool_choice"], json!("auto"));
        assert_eq!(b["tool_stream"], json!(true));
        assert!(b.get("stream_options").is_none());

        req.model = "glm-5.3-flash".into();
        req.thinking = true;
        let b = request_body(CloudProvider::Glm, &req);
        assert!(b.get("thinking").is_none());
        assert_eq!(b["reasoning_effort"], json!("high"));
        assert_eq!(b["max_tokens"], json!(4096 + GLM_STREAM_REASONING_ALLOWANCE));

        req.model = "glm-4.5-air".into();
        req.tool_choice = ToolChoice::None;
        let b = request_body(CloudProvider::Glm, &req);
        assert!(b.get("tools").is_none() && b.get("tool_choice").is_none() && b.get("tool_stream").is_none());
        assert_eq!(b["thinking"], json!({"type": "enabled"}));
    }

    #[test]
    fn accumulator_and_collector() {
        let evs = [
            CloudEvent::Reasoning("r".into()),
            CloudEvent::ToolCallDelta { index: 1, id: Some("b".into()), name: Some("read".into()), args_fragment: "{\"pa".into() },
            CloudEvent::ToolCallDelta { index: 0, id: Some("a".into()), name: Some("list".into()), args_fragment: String::new() },
            CloudEvent::ToolCallDelta { index: 1, id: None, name: None, args_fragment: "th\":\"x\"}".into() },
            CloudEvent::Done { finish: FinishReason::ToolCalls, usage: None },
        ];
        let mut acc = ToolCallAccumulator::default();
        let started: Vec<_> = evs.iter().filter_map(|e| acc.push(e)).collect();
        assert_eq!(started, vec![(1, "read".to_string()), (0, "list".to_string())]);
        let mut c = TurnCollector::default();
        evs.iter().for_each(|e| c.push(e));
        let m = c.message();
        assert_eq!(m.reasoning_content.as_deref(), Some("r"));
        assert_eq!(
            m.tool_calls,
            vec![
                CloudToolCall { id: "a".into(), name: "list".into(), arguments: "{}".into() },
                CloudToolCall { id: "b".into(), name: "read".into(), arguments: "{\"path\":\"x\"}".into() },
            ]
        );
        assert_eq!(c.finish, Some(FinishReason::ToolCalls));
    }

    #[test]
    fn endpoints_under_base() {
        let e = CloudEndpoints::under("http://127.0.0.1:9/");
        assert_eq!(e.deepseek, "http://127.0.0.1:9/deepseek");
        assert_eq!(e.glm_global, "http://127.0.0.1:9/glm");
        assert_eq!(e.glm_china, "http://127.0.0.1:9/glm-cn");
    }
}
