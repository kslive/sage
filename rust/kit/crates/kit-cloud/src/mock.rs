//! Scripted mock of the DeepSeek and GLM chat-completions APIs (feature `mock`): tests, the eval
//! suite and live QA point the app at it (`SAGE_CLOUD_BASE=<base>` → [`CloudEndpoints::under`])
//! instead of the real services. Std-only HTTP/1.1, one thread per connection, chunked SSE.
//!
//! Routes (prefix picks provider + region): `{base}/deepseek/…`, `{base}/glm/…`, `{base}/glm-cn/…`
//! (bare `{base}/…` = DeepSeek), each with `GET models` and `POST chat/completions`. Control:
//! `GET /__mock/requests` (JSON log of every API request with its parsed body),
//! `DELETE /__mock/requests`, `POST /__mock/script` (replace the [`MockScript`]), `GET /__mock/health`.
//!
//! A request is answered by the first matching [`MockRule`] of the script (rules with `times` are
//! used up), else by the built-in behaviour:
//! * keys: empty / `bad…` / `mock-401` → 401. GLM keys starting `cn-` belong to BigModel China:
//!   rejected (401) on `glm`, accepted on `glm-cn` — every other key the other way round (region
//!   auto-detection tests).
//! * `GET models` → DeepSeek `deepseek-flash`, `deepseek-v4-pro`; GLM a raw list incl. non-chat ids.
//! * chat magic keys (after an optional `cn-`): `mock-402` quota, `mock-429` rate limit
//!   (`Retry-After: 2`), `mock-500`, `mock-503`, `mock-context` (context too long),
//!   `mock-stall-connect` (no response head for 120 s), `mock-stall-first` (head + keep-alives,
//!   no token for 120 s), `mock-stall-idle` (two chunks, then keep-alives only for 120 s),
//!   `mock-close` (connection dropped mid-stream), `mock-abort` (`finish_reason: sensitive`),
//!   `mock-dsml` (DeepSeek DSML leak in `content`, then a text answer after the tool results),
//!   `mock-tools` (two parallel `list` calls for `Work/W/Meetings` + `Work/U/Meetings`, then a text
//!   answer after the tool results).
//! * any other key → `Mock answer: <last user text>` (after tool results: `Mock answer after <n>
//!   tool result(s).`), with reasoning deltas when the request enables thinking.
//!
//! Synthesized streams follow each provider's chunk shape (DeepSeek: `object`,
//! `system_fingerprint`, `logprobs`, usage with `prompt_cache_hit_tokens`; GLM: usage with
//! `prompt_tokens_details`, whole tool calls in one chunk unless the request set `tool_stream`).

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::client::{CloudClient, CloudEndpoints};

/// Built-in SSE fixtures (`fixtures/sse/<name>.sse`), servable by name ([`MockReply::fixture`]).
pub const FIXTURES: &[(&str, &str)] = &[
    ("deepseek_text", include_str!("../fixtures/sse/deepseek_text.sse")),
    ("deepseek_reasoning", include_str!("../fixtures/sse/deepseek_reasoning.sse")),
    ("deepseek_tool_calls_parallel", include_str!("../fixtures/sse/deepseek_tool_calls_parallel.sse")),
    ("deepseek_length", include_str!("../fixtures/sse/deepseek_length.sse")),
    ("deepseek_dsml_leak", include_str!("../fixtures/sse/deepseek_dsml_leak.sse")),
    ("deepseek_insufficient_resource", include_str!("../fixtures/sse/deepseek_insufficient_resource.sse")),
    ("deepseek_stream_error", include_str!("../fixtures/sse/deepseek_stream_error.sse")),
    ("glm_text_reasoning", include_str!("../fixtures/sse/glm_text_reasoning.sse")),
    ("glm_tool_stream", include_str!("../fixtures/sse/glm_tool_stream.sse")),
    ("glm_tool_single_chunk", include_str!("../fixtures/sse/glm_tool_single_chunk.sse")),
    ("glm_abort_sensitive", include_str!("../fixtures/sse/glm_abort_sensitive.sse")),
    ("glm_context_exceeded", include_str!("../fixtures/sse/glm_context_exceeded.sse")),
];

pub fn fixture(name: &str) -> Option<&'static str> {
    FIXTURES.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
}

// ---------------------------------------------------------------------------------------------
// Script

/// Ordered rules; the first match answers.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MockScript {
    pub rules: Vec<MockRule>,
}

impl MockScript {
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }

    pub fn new(rules: Vec<MockRule>) -> Self {
        Self { rules }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MockRule {
    pub when: MockWhen,
    pub reply: MockReply,
    /// Answer at most this many requests (then the rule is skipped).
    pub times: Option<u32>,
}

impl MockRule {
    pub fn new(when: MockWhen, reply: MockReply) -> Self {
        Self { when, reply, times: None }
    }
    pub fn times(mut self, n: u32) -> Self {
        self.times = Some(n);
        self
    }
}

/// Conditions (all set ones must hold). Strings compare exactly unless named `…contains`
/// (case-insensitive substring).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MockWhen {
    /// `deepseek` | `glm`.
    pub provider: Option<String>,
    /// `global` | `cn`.
    pub region: Option<String>,
    /// `models` | `chat`.
    pub endpoint: Option<String>,
    pub key: Option<String>,
    pub key_prefix: Option<String>,
    pub model: Option<String>,
    /// Role of the last message: `system` | `user` | `assistant` | `tool`.
    pub last_role: Option<String>,
    pub last_user_contains: Option<String>,
    pub last_tool_contains: Option<String>,
    /// Number of tool messages after the last user message (0 = first step of a turn).
    pub tool_results: Option<usize>,
    pub has_tools: Option<bool>,
    /// A tool of this name is offered.
    pub offers_tool: Option<String>,
    /// The request enables provider reasoning.
    pub thinking: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MockCall {
    pub id: Option<String>,
    pub name: String,
    /// JSON object (sent as its string form) or a string sent verbatim (malformed-call tests).
    pub arguments: Value,
}

/// What to answer. Error / models / raw SSE / synthesized stream, plus timing.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MockReply {
    /// Non-200 → JSON error response with `body` (default: the provider's error shape).
    pub status: Option<u16>,
    /// JSON body for error / models responses.
    pub body: Option<Value>,
    pub headers: Vec<(String, String)>,
    /// `GET models` ids.
    pub models: Option<Vec<String>>,
    /// Synthesized stream: reasoning deltas, then text deltas, then tool-call deltas.
    pub reasoning: Option<String>,
    pub text: Option<String>,
    pub tool_calls: Vec<MockCall>,
    /// `finish_reason` (default `tool_calls` when calls, else `stop`); an abort reason
    /// (`sensitive`, …) ends the stream without `[DONE]`.
    pub finish: Option<String>,
    /// Characters per synthesized delta (default 8).
    pub chunk_chars: Option<usize>,
    /// Raw SSE body (events separated by blank lines), or a built-in fixture name.
    pub sse: Option<String>,
    pub fixture: Option<String>,
    /// Before the response head (connect-timeout tests).
    pub delay_ms: u64,
    /// After the head, before the first event; keep-alive comments meanwhile.
    pub first_token_ms: u64,
    pub chunk_delay_ms: u64,
    /// Stall (keep-alives only) for `stall_ms` before event number `stall_after`.
    pub stall_after: Option<usize>,
    pub stall_ms: u64,
    /// Keep-alive comment period (default 500 ms).
    pub keepalive_ms: Option<u64>,
    /// Drop the connection halfway through the events (no terminating chunk).
    pub close_early: bool,
}

impl MockReply {
    pub fn text(text: impl Into<String>) -> Self {
        Self { text: Some(text.into()), ..Default::default() }
    }

    /// Tool calls `(name, arguments)` with ids `call_<n>`.
    pub fn tool_calls(calls: Vec<(&str, Value)>) -> Self {
        Self {
            tool_calls: calls.into_iter().map(|(n, a)| MockCall { id: None, name: n.to_string(), arguments: a }).collect(),
            ..Default::default()
        }
    }

    /// Error with the provider's default body for `status` (or `body` if given later).
    pub fn error(status: u16) -> Self {
        Self { status: Some(status), ..Default::default() }
    }

    pub fn fixture(name: &str) -> Self {
        Self { fixture: Some(name.to_string()), ..Default::default() }
    }

    pub fn with_reasoning(mut self, r: impl Into<String>) -> Self {
        self.reasoning = Some(r.into());
        self
    }
}

/// One API request as the mock saw it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MockRequest {
    pub method: String,
    pub path: String,
    /// `deepseek` | `glm`.
    pub provider: String,
    /// `global` | `cn`.
    pub region: String,
    /// `models` | `chat`.
    pub endpoint: String,
    /// Bearer key.
    pub key: String,
    /// Lower-case names.
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

impl MockRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        let n = name.to_ascii_lowercase();
        self.headers.iter().find(|(k, _)| *k == n).map(|(_, v)| v.as_str())
    }

    fn messages(&self) -> &[Value] {
        self.body.get("messages").and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }

    fn content_of(m: &Value) -> String {
        match m.get("content") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(o) => o.to_string(),
        }
    }

    fn last_with_role(&self, role: &str) -> Option<String> {
        self.messages().iter().rev().find(|m| m["role"] == role).map(Self::content_of)
    }

    /// Tool messages after the last user message.
    pub fn tool_results(&self) -> usize {
        self.messages().iter().rev().take_while(|m| m["role"] != "user").filter(|m| m["role"] == "tool").count()
    }

    pub fn thinking(&self) -> bool {
        self.body.pointer("/thinking/type").and_then(Value::as_str) == Some("enabled")
            || (self.provider == "glm"
                && matches!(self.body.get("reasoning_effort").and_then(Value::as_str), Some("high" | "max")))
    }

    fn offers(&self, tool: &str) -> bool {
        self.body
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|ts| ts.iter().any(|t| t.pointer("/function/name").and_then(Value::as_str) == Some(tool)))
    }
}

fn ci_contains(hay: &str, needle: &str) -> bool {
    hay.to_lowercase().contains(&needle.to_lowercase())
}

impl MockWhen {
    fn matches(&self, r: &MockRequest) -> bool {
        let eq = |want: &Option<String>, have: &str| want.as_deref().is_none_or(|w| w == have);
        let last_role = r.messages().last().and_then(|m| m["role"].as_str()).unwrap_or("");
        eq(&self.provider, &r.provider)
            && eq(&self.region, &r.region)
            && eq(&self.endpoint, &r.endpoint)
            && eq(&self.key, &r.key)
            && self.key_prefix.as_deref().is_none_or(|p| r.key.starts_with(p))
            && eq(&self.model, r.body.get("model").and_then(Value::as_str).unwrap_or(""))
            && eq(&self.last_role, last_role)
            && self
                .last_user_contains
                .as_deref()
                .is_none_or(|n| r.last_with_role("user").is_some_and(|c| ci_contains(&c, n)))
            && self
                .last_tool_contains
                .as_deref()
                .is_none_or(|n| r.last_with_role("tool").is_some_and(|c| ci_contains(&c, n)))
            && self.tool_results.is_none_or(|n| r.tool_results() == n)
            && self.has_tools.is_none_or(|h| r.body.get("tools").and_then(Value::as_array).is_some_and(|t| !t.is_empty()) == h)
            && self.offers_tool.as_deref().is_none_or(|t| r.offers(t))
            && self.thinking.is_none_or(|t| r.thinking() == t)
    }
}

// ---------------------------------------------------------------------------------------------
// Built-in behaviour

const STALL_MS: u64 = 120_000;

fn error_body(provider: &str, status: u16, glm_code: &str, message: &str) -> Value {
    if provider == "glm" {
        json!({"error": {"code": glm_code, "message": message}})
    } else {
        let kind = if status >= 500 { "server_error" } else { "invalid_request_error" };
        json!({"error": {"message": message, "type": kind, "param": null, "code": kind}})
    }
}

fn default_error(provider: &str, status: u16) -> Value {
    match status {
        401 => error_body(provider, 401, "1000", "Authentication Fails, Your api key is invalid"),
        402 => error_body(provider, 402, "1113", "Insufficient Balance"),
        429 => error_body(provider, 429, "1302", "Rate Limit Reached"),
        503 => error_body(provider, 503, "1305", "Server Overloaded"),
        s => error_body(provider, s, "1200", "Internal Server Error"),
    }
}

fn key_rejected(r: &MockRequest) -> bool {
    let k = r.key.as_str();
    k.is_empty() || k.starts_with("bad") || k == "mock-401" || (r.provider == "glm" && (r.region == "cn") != k.starts_with("cn-"))
}

fn builtin(r: &MockRequest) -> MockReply {
    let p = r.provider.as_str();
    if key_rejected(r) {
        return MockReply { status: Some(401), body: Some(default_error(p, 401)), ..Default::default() };
    }
    if r.endpoint == "models" {
        let ids = if p == "glm" {
            vec!["glm-4.6v", "glm-5.3-flash", "glm-5.4", "embedding-3", "glm-4.6"]
        } else {
            vec!["deepseek-flash", "deepseek-v4-pro"]
        };
        return MockReply { models: Some(ids.into_iter().map(String::from).collect()), ..Default::default() };
    }
    let glm = p == "glm";
    let err = |status: u16, glm_status: u16, code: &str, msg: &str| MockReply {
        status: Some(if glm { glm_status } else { status }),
        body: Some(error_body(p, status, code, msg)),
        ..Default::default()
    };
    let steps = r.tool_results();
    let reasoning = r.thinking().then(|| "Mock reasoning about the request.".to_string());
    let answer = |text: String| MockReply { text: Some(text), reasoning: reasoning.clone(), ..Default::default() };
    match r.key.strip_prefix("cn-").unwrap_or(&r.key) {
        "mock-402" => err(402, 429, "1113", "Insufficient Balance"),
        "mock-429" => MockReply {
            headers: vec![("Retry-After".into(), "2".into())],
            ..err(429, 429, "1302", "Rate Limit Reached")
        },
        "mock-500" => err(500, 500, "1200", "Internal Server Error"),
        "mock-503" => err(503, 429, "1305", "Server Overloaded"),
        "mock-context" => err(
            400,
            400,
            "1261",
            if glm { "Prompt too long" } else { "This model's maximum context length is 131072 tokens" },
        ),
        "mock-stall-connect" => MockReply { delay_ms: STALL_MS, ..answer("late".into()) },
        "mock-stall-first" => MockReply { first_token_ms: STALL_MS, ..answer("late".into()) },
        "mock-stall-idle" => MockReply {
            stall_after: Some(2),
            stall_ms: STALL_MS,
            chunk_chars: Some(4),
            ..MockReply::text("Начинаю отвечать и замолкаю.")
        },
        "mock-close" => MockReply { close_early: true, chunk_chars: Some(4), ..MockReply::text("Обрыв связи посреди ответа.") },
        "mock-abort" => MockReply { finish: Some("sensitive".into()), ..MockReply::text("Начало ответа") },
        "mock-dsml" if steps == 0 => MockReply::fixture("deepseek_dsml_leak"),
        "mock-tools" if steps == 0 => MockReply {
            reasoning,
            ..MockReply::tool_calls(vec![
                ("list", json!({"path": "Work/W/Meetings"})),
                ("list", json!({"path": "Work/U/Meetings"})),
            ])
        },
        "mock-dsml" | "mock-tools" => answer("Нашёл встречи в обеих папках Meetings.".into()),
        _ if steps > 0 => answer(format!("Mock answer after {steps} tool result(s).")),
        _ => answer(format!("Mock answer: {}", r.last_with_role("user").unwrap_or_default())),
    }
}

// ---------------------------------------------------------------------------------------------
// SSE synthesis

static STREAM_SEQ: AtomicU64 = AtomicU64::new(1);

fn pieces(s: &str, n: usize) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    chars.chunks(n.max(1)).map(|c| c.iter().collect()).collect()
}

/// Synthesized `data:` payloads (without `[DONE]`).
fn synth(r: &MockRequest, reply: &MockReply) -> Vec<String> {
    let glm = r.provider == "glm";
    let model = r.body.get("model").and_then(Value::as_str).unwrap_or("mock").to_string();
    let id = format!("mock-{}", STREAM_SEQ.fetch_add(1, Ordering::Relaxed));
    let chunk = |delta: Value, finish: Option<&str>, usage: Option<Value>| -> String {
        let mut choice = json!({"index": 0, "delta": delta});
        if glm {
            if let Some(f) = finish {
                choice["finish_reason"] = json!(f);
            }
        } else {
            choice["logprobs"] = Value::Null;
            choice["finish_reason"] = finish.map_or(Value::Null, |f| json!(f));
        }
        let mut c = if glm {
            json!({"id": id, "created": 1765500000, "model": model, "choices": [choice]})
        } else {
            json!({"id": id, "object": "chat.completion.chunk", "created": 1765500000, "model": model,
                   "system_fingerprint": "fp_mock", "choices": [choice]})
        };
        if let Some(u) = usage {
            c["usage"] = u;
        }
        c.to_string()
    };
    let n = reply.chunk_chars.unwrap_or(8);
    let mut out = vec![chunk(json!({"role": "assistant", "content": ""}), None, None)];
    let mut completion_chars = 0;
    if let Some(rs) = &reply.reasoning {
        completion_chars += rs.chars().count();
        for p in pieces(rs, n) {
            let d = if glm { json!({"reasoning_content": p}) } else { json!({"content": null, "reasoning_content": p}) };
            out.push(chunk(d, None, None));
        }
    }
    if let Some(t) = &reply.text {
        completion_chars += t.chars().count();
        for p in pieces(t, n) {
            out.push(chunk(json!({"content": p}), None, None));
        }
    }
    let streamed_tools = !glm || r.body.get("tool_stream") == Some(&json!(true));
    for (i, c) in reply.tool_calls.iter().enumerate() {
        let call_id = c.id.clone().unwrap_or_else(|| format!("call_{i:02}_mock"));
        let args = match &c.arguments {
            Value::String(s) => s.clone(),
            Value::Null => "{}".into(),
            o => o.to_string(),
        };
        completion_chars += args.chars().count();
        if streamed_tools {
            let head = json!({"index": i, "id": call_id, "type": "function", "function": {"name": c.name, "arguments": ""}});
            out.push(chunk(json!({"tool_calls": [head]}), None, None));
            for p in pieces(&args, n) {
                out.push(chunk(json!({"tool_calls": [{"index": i, "function": {"arguments": p}}]}), None, None));
            }
        } else {
            let whole = json!({"index": i, "id": call_id, "type": "function", "function": {"name": c.name, "arguments": args}});
            out.push(chunk(json!({"role": "assistant", "tool_calls": [whole]}), None, None));
        }
    }
    let finish = reply.finish.clone().unwrap_or_else(|| if reply.tool_calls.is_empty() { "stop" } else { "tool_calls" }.into());
    let prompt = (r.body.to_string().len() / 4) as u64;
    let completion = (completion_chars / 4).max(1) as u64;
    let usage = if glm {
        json!({"prompt_tokens": prompt, "completion_tokens": completion, "total_tokens": prompt + completion,
               "prompt_tokens_details": {"cached_tokens": 0}})
    } else {
        json!({"prompt_tokens": prompt, "completion_tokens": completion, "total_tokens": prompt + completion,
               "prompt_cache_hit_tokens": 0, "prompt_cache_miss_tokens": prompt})
    };
    let final_delta = if glm { json!({"role": "assistant", "content": ""}) } else { json!({"content": ""}) };
    out.push(chunk(final_delta, Some(&finish), Some(usage)));
    out
}

// ---------------------------------------------------------------------------------------------
// Server

struct Shared {
    script: Mutex<(MockScript, Vec<u32>)>,
    log: Mutex<Vec<MockRequest>>,
    stop: AtomicBool,
}

/// Running mock server; stops accepting on drop (streams in flight end on their own).
pub struct MockServer {
    base: String,
    addr: SocketAddr,
    shared: Arc<Shared>,
}

impl MockServer {
    /// Binds `127.0.0.1:0`.
    pub fn start(script: MockScript) -> io::Result<MockServer> {
        Self::bind("127.0.0.1:0", script)
    }

    pub fn bind(addr: &str, script: MockScript) -> io::Result<MockServer> {
        let listener = TcpListener::bind(addr)?;
        let addr = listener.local_addr()?;
        let uses = vec![0; script.rules.len()];
        let shared = Arc::new(Shared { script: Mutex::new((script, uses)), log: Mutex::new(vec![]), stop: AtomicBool::new(false) });
        let s2 = shared.clone();
        thread::Builder::new().name("kit-cloud-mock".into()).spawn(move || {
            for conn in listener.incoming() {
                if s2.stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(sock) = conn else { continue };
                let s3 = s2.clone();
                let _ = thread::Builder::new().name("kit-cloud-mock-conn".into()).spawn(move || {
                    let _ = handle(sock, &s3);
                });
            }
        })?;
        Ok(MockServer { base: format!("http://{addr}"), addr, shared })
    }

    /// `http://127.0.0.1:<port>` (the value for `SAGE_CLOUD_BASE`).
    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn endpoints(&self) -> CloudEndpoints {
        CloudEndpoints::under(&self.base)
    }

    pub fn client(&self) -> CloudClient {
        CloudClient::with_endpoints(self.endpoints())
    }

    /// Every API request so far (control requests excluded).
    pub fn requests(&self) -> Vec<MockRequest> {
        self.shared.log.lock().unwrap().clone()
    }

    pub fn clear_requests(&self) {
        self.shared.log.lock().unwrap().clear();
    }

    pub fn set_script(&self, script: MockScript) {
        let uses = vec![0; script.rules.len()];
        *self.shared.script.lock().unwrap() = (script, uses);
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
    }
}

struct RawRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn read_request(sock: &TcpStream) -> io::Result<RawRequest> {
    let mut r = BufReader::new(sock.try_clone()?);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut headers = vec![];
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? == 0 {
            break;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            if k == "content-length" {
                len = v.trim().parse().unwrap_or(0);
            }
            headers.push((k, v.trim().to_string()));
        }
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    Ok(RawRequest { method, path, headers, body })
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

fn write_json(sock: &mut TcpStream, status: u16, headers: &[(String, String)], body: &Value) -> io::Result<()> {
    let b = body.to_string();
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        reason(status),
        b.len()
    );
    for (k, v) in headers {
        head += &format!("{k}: {v}\r\n");
    }
    head += "\r\n";
    sock.write_all(head.as_bytes())?;
    sock.write_all(b.as_bytes())?;
    sock.flush()
}

fn write_chunk(sock: &mut TcpStream, data: &str) -> io::Result<()> {
    sock.write_all(format!("{:x}\r\n{data}\r\n", data.len()).as_bytes())?;
    sock.flush()
}

/// Sleeps `ms` writing keep-alive comments (fails once the client is gone).
fn keepalive(sock: &mut TcpStream, ms: u64, period: u64, stop: &AtomicBool) -> io::Result<()> {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        if stop.load(Ordering::SeqCst) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let step = Duration::from_millis(period.max(10)).min(end.saturating_duration_since(Instant::now()));
        thread::sleep(step);
        write_chunk(sock, ": keep-alive\n\n")?;
    }
    Ok(())
}

/// Sleeps `ms` before the head; returns early (Err) when the client hangs up.
fn wait_before_head(sock: &TcpStream, ms: u64, stop: &AtomicBool) -> io::Result<()> {
    let end = Instant::now() + Duration::from_millis(ms);
    sock.set_nonblocking(true)?;
    let res = loop {
        if Instant::now() >= end {
            break Ok(());
        }
        if stop.load(Ordering::SeqCst) {
            break Err(io::ErrorKind::Interrupted.into());
        }
        match sock.peek(&mut [0u8; 1]) {
            Ok(0) => break Err(io::ErrorKind::ConnectionAborted.into()),
            Err(e) if e.kind() != io::ErrorKind::WouldBlock => break Err(e),
            _ => thread::sleep(Duration::from_millis(20)),
        }
    };
    sock.set_nonblocking(false)?;
    res
}

fn route(path: &str) -> Option<(String, String, String)> {
    let path = path.split('?').next().unwrap_or(path);
    let (prefix, endpoint) = if let Some(p) = path.strip_suffix("/chat/completions") {
        (p, "chat")
    } else {
        (path.strip_suffix("/models")?, "models")
    };
    let prefix = prefix.trim_matches('/').to_ascii_lowercase();
    let provider = if prefix.contains("glm") { "glm" } else { "deepseek" };
    let region = if prefix.ends_with("-cn") || prefix.ends_with("/cn") || prefix == "cn" { "cn" } else { "global" };
    Some((provider.into(), region.into(), endpoint.into()))
}

fn handle(mut sock: TcpStream, shared: &Shared) -> io::Result<()> {
    sock.set_read_timeout(Some(Duration::from_secs(10)))?;
    let raw = read_request(&sock)?;
    let path = raw.path.split('?').next().unwrap_or("").to_string();
    if let Some(ctl) = path.strip_prefix("/__mock/") {
        return control(&mut sock, shared, &raw.method, ctl, &raw.body);
    }
    let Some((provider, region, endpoint)) = route(&path) else {
        return write_json(&mut sock, 404, &[], &json!({"error": {"message": format!("no route {path}")}}));
    };
    let key = raw
        .headers
        .iter()
        .find(|(k, _)| k == "authorization")
        .map(|(_, v)| v.strip_prefix("Bearer ").unwrap_or(v).trim().to_string())
        .unwrap_or_default();
    let body = serde_json::from_slice(&raw.body).unwrap_or(Value::Null);
    let req = MockRequest { method: raw.method, path: raw.path, provider, region, endpoint, key, headers: raw.headers, body };
    shared.log.lock().unwrap().push(req.clone());
    let reply = {
        let mut g = shared.script.lock().unwrap();
        let (script, uses) = &mut *g;
        let hit = script
            .rules
            .iter()
            .enumerate()
            .find(|(i, rule)| rule.times.is_none_or(|t| uses[*i] < t) && rule.when.matches(&req));
        match hit {
            Some((i, rule)) => {
                uses[i] += 1;
                rule.reply.clone()
            }
            None => builtin(&req),
        }
    };
    respond(&mut sock, shared, &req, &reply)
}

fn control(sock: &mut TcpStream, shared: &Shared, method: &str, what: &str, body: &[u8]) -> io::Result<()> {
    match (method, what) {
        ("GET", "health") => write_json(sock, 200, &[], &json!("ok")),
        ("GET", "requests") => {
            let log = serde_json::to_value(&*shared.log.lock().unwrap()).unwrap_or(Value::Null);
            write_json(sock, 200, &[], &log)
        }
        ("DELETE", "requests") => {
            shared.log.lock().unwrap().clear();
            write_json(sock, 200, &[], &json!("cleared"))
        }
        ("POST", "script") => match serde_json::from_slice::<MockScript>(body) {
            Ok(script) => {
                let n = script.rules.len();
                *shared.script.lock().unwrap() = (script, vec![0; n]);
                write_json(sock, 200, &[], &json!({"rules": n}))
            }
            Err(e) => write_json(sock, 400, &[], &json!({"error": {"message": e.to_string()}})),
        },
        _ => write_json(sock, 404, &[], &json!({"error": {"message": "unknown control route"}})),
    }
}

fn respond(sock: &mut TcpStream, shared: &Shared, req: &MockRequest, reply: &MockReply) -> io::Result<()> {
    if reply.delay_ms > 0 {
        wait_before_head(sock, reply.delay_ms, &shared.stop)?;
    }
    if let Some(status) = reply.status.filter(|s| *s != 200) {
        let body = reply.body.clone().unwrap_or_else(|| default_error(&req.provider, status));
        return write_json(sock, status, &reply.headers, &body);
    }
    if let Some(models) = &reply.models {
        let data: Vec<Value> = models.iter().map(|m| json!({"id": m, "object": "model", "owned_by": req.provider})).collect();
        return write_json(sock, 200, &reply.headers, &json!({"object": "list", "data": data}));
    }
    if req.endpoint == "models" || reply.body.is_some() {
        let body = reply.body.clone().unwrap_or_else(|| json!({"object": "list", "data": []}));
        return write_json(sock, 200, &reply.headers, &body);
    }
    // SSE events, each written as one HTTP chunk.
    let raw = reply.fixture.as_deref().and_then(fixture).map(str::to_string).or_else(|| reply.sse.clone());
    let events: Vec<String> = match raw {
        Some(body) => body
            .replace("\r\n", "\n")
            .split("\n\n")
            .filter(|e| !e.trim().is_empty())
            .map(|e| format!("{}\n\n", e.trim_matches('\n')))
            .collect(),
        None => {
            let mut ev: Vec<String> = synth(req, reply).into_iter().map(|p| format!("data: {p}\n\n")).collect();
            let aborted = reply.finish.as_deref().is_some_and(crate::chat::is_abort_reason);
            if !aborted {
                ev.push("data: [DONE]\n\n".into());
            }
            ev
        }
    };
    let mut head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n".to_string();
    for (k, v) in &reply.headers {
        head += &format!("{k}: {v}\r\n");
    }
    head += "\r\n";
    sock.write_all(head.as_bytes())?;
    sock.flush()?;
    let period = reply.keepalive_ms.unwrap_or(500);
    if reply.first_token_ms > 0 {
        keepalive(sock, reply.first_token_ms, period, &shared.stop)?;
    }
    let cut = reply.close_early.then_some(events.len() / 2);
    for (i, ev) in events.iter().enumerate() {
        if cut == Some(i) {
            return sock.shutdown(Shutdown::Both);
        }
        if reply.stall_after == Some(i) {
            keepalive(sock, reply.stall_ms, period, &shared.stop)?;
        }
        write_chunk(sock, ev)?;
        if reply.chunk_delay_ms > 0 {
            thread::sleep(Duration::from_millis(reply.chunk_delay_ms));
        }
    }
    sock.write_all(b"0\r\n\r\n")?;
    sock.flush()?;
    // Let the client read everything before the socket closes.
    let _ = sock.shutdown(Shutdown::Write);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes() {
        assert_eq!(route("/deepseek/chat/completions"), Some(("deepseek".into(), "global".into(), "chat".into())));
        assert_eq!(route("/chat/completions"), Some(("deepseek".into(), "global".into(), "chat".into())));
        assert_eq!(route("/glm/models"), Some(("glm".into(), "global".into(), "models".into())));
        assert_eq!(route("/glm-cn/chat/completions?x=1"), Some(("glm".into(), "cn".into(), "chat".into())));
        assert_eq!(route("/nope"), None);
    }

    #[test]
    fn every_fixture_is_embedded() {
        assert!(FIXTURES.iter().all(|(_, b)| b.contains("data:")));
        assert!(fixture("deepseek_dsml_leak").is_some());
    }

    #[test]
    fn script_json_round_trip() {
        let s = MockScript::from_json(
            r#"{"rules":[{"when":{"provider":"deepseek","tool_results":0},"reply":{"tool_calls":[{"name":"list","arguments":{"path":""}}]},"times":1}]}"#,
        )
        .unwrap();
        assert_eq!(s.rules[0].times, Some(1));
        assert_eq!(s.rules[0].reply.tool_calls[0].name, "list");
    }
}
