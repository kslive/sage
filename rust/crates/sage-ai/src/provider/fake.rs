//! `FakeProvider`: replays recorded provider event scripts (`rust/tests/fixtures/provider-scripts/*.json`)
//! or a closure. Used by the chat UI interaction tests (W11/W12), deterministic eval checks (W09) and the
//! runtime's own tests. It is a real `Provider` (no tool-layer shortcuts): the agent loop, the internal MCP
//! server, the journal and the session store all run for real around it.
//!
//! Script JSON:
//! ```json
//! { "engine": {"engine":"deepseek","model":"deepseek-flash","display":"DeepSeek · deepseek-flash"},
//!   "caps": {"native_tools":true,"grammar":false,"reasoning":true,"context_tokens":65536,"small_model":false},
//!   "event_delay_ms": 0,
//!   "steps": [
//!     {"events":[{"reasoning":"…"},{"text":"Смотрю."},{"tool_call":{"id":"c1","name":"list","args":{"path":"Work/W/Meetings"}}}]},
//!     {"events":[{"text":"В папке 3 заметки: …"}], "finish":"stop"},
//!     {"error":{"kind":"cloud_timeout","provider":"deepseek"}}
//!   ] }
//! ```
//! Each `stream` call consumes the next step. `finish` defaults to `tool_calls` when the step has calls,
//! else `stop`. `ToolCallStarted` is emitted automatically before every `tool_call`. An exhausted script
//! fails the call with `Internal("script exhausted")` (tests see exactly how many steps ran).

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use kit_platform::http::CancelToken;
use serde::{Deserialize, Serialize};

use super::{Caps, Finish, FinishReason, Provider, ProviderEvent, ProviderRequest, Usage};
use crate::engine::{AiEngine, EngineRef};
use crate::error::AgentError;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FakeStep {
    #[serde(default)]
    pub events: Vec<ProviderEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<FinishReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AgentError>,
    /// Overrides the script's `event_delay_ms` for this step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_ms: Option<u64>,
}

impl FakeStep {
    pub fn text(t: &str) -> FakeStep {
        FakeStep { events: vec![ProviderEvent::Text(t.into())], ..Default::default() }
    }
    pub fn call(id: &str, name: &str, args: serde_json::Value) -> FakeStep {
        FakeStep { events: vec![ProviderEvent::ToolCall(super::ToolCall { id: id.into(), name: name.into(), args })], ..Default::default() }
    }
    pub fn error(e: AgentError) -> FakeStep {
        FakeStep { error: Some(e), ..Default::default() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderScript {
    pub engine: EngineRef,
    pub caps: Caps,
    #[serde(default)]
    pub event_delay_ms: u64,
    pub steps: Vec<FakeStep>,
}

type StepFn = dyn Fn(&ProviderRequest, usize) -> FakeStep + Send + Sync;

enum Source {
    Script(Vec<FakeStep>),
    Func(Box<StepFn>),
}

pub struct FakeProvider {
    engine: EngineRef,
    caps: Caps,
    delay: Duration,
    source: Source,
    calls: Mutex<usize>,
    requests: Mutex<Vec<ProviderRequest>>,
}

impl FakeProvider {
    pub fn from_script(s: ProviderScript) -> FakeProvider {
        FakeProvider {
            engine: s.engine,
            caps: s.caps,
            delay: Duration::from_millis(s.event_delay_ms),
            source: Source::Script(s.steps),
            calls: Mutex::new(0),
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn load(path: &Path) -> Result<FakeProvider, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let script: ProviderScript = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self::from_script(script))
    }

    /// Cloud-like engine (`DeepSeek · fake`, native tools, 64k context) replaying `steps`.
    pub fn cloud(steps: Vec<FakeStep>) -> FakeProvider {
        Self::from_script(ProviderScript { engine: Self::engine_ref(AiEngine::DeepSeek), caps: Self::cloud_caps(), event_delay_ms: 0, steps })
    }

    /// Small-local-like engine (`На Mac · fake`, grammar, 32k context, small_model).
    pub fn local(steps: Vec<FakeStep>) -> FakeProvider {
        Self::from_script(ProviderScript { engine: Self::engine_ref(AiEngine::Local), caps: Self::local_caps(), event_delay_ms: 0, steps })
    }

    /// Steps computed from each request (`step` = 0-based call index).
    pub fn from_fn(engine: EngineRef, caps: Caps, f: impl Fn(&ProviderRequest, usize) -> FakeStep + Send + Sync + 'static) -> FakeProvider {
        FakeProvider {
            engine,
            caps,
            delay: Duration::ZERO,
            source: Source::Func(Box::new(f)),
            calls: Mutex::new(0),
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn with_caps(mut self, caps: Caps) -> FakeProvider {
        self.caps = caps;
        self
    }

    pub fn with_delay(mut self, d: Duration) -> FakeProvider {
        self.delay = d;
        self
    }

    pub fn engine_ref(engine: AiEngine) -> EngineRef {
        let display = match engine {
            AiEngine::Local => "На Mac · fake",
            AiEngine::DeepSeek => "DeepSeek · fake",
            AiEngine::Glm => "GLM · fake",
        };
        EngineRef { engine, model: "fake".into(), display: display.into() }
    }

    pub fn cloud_caps() -> Caps {
        Caps { native_tools: true, grammar: false, reasoning: true, context_tokens: 65_536, small_model: false }
    }

    pub fn local_caps() -> Caps {
        Caps { native_tools: true, grammar: true, reasoning: false, context_tokens: 32_768, small_model: true }
    }

    /// Requests received so far (assert history, tools offered, temperatures).
    pub fn requests(&self) -> Vec<ProviderRequest> {
        self.requests.lock().unwrap().clone()
    }

    pub fn call_count(&self) -> usize {
        *self.calls.lock().unwrap()
    }

    fn next_step(&self, req: &ProviderRequest) -> FakeStep {
        let mut n = self.calls.lock().unwrap();
        let i = *n;
        *n += 1;
        drop(n);
        match &self.source {
            Source::Script(steps) => steps
                .get(i)
                .cloned()
                .unwrap_or_else(|| FakeStep::error(AgentError::Internal("script exhausted".into()))),
            Source::Func(f) => f(req, i),
        }
    }
}

impl Provider for FakeProvider {
    fn engine(&self) -> EngineRef {
        self.engine.clone()
    }

    fn caps(&self) -> Caps {
        self.caps
    }

    fn stream(&self, req: ProviderRequest, cancel: &CancelToken, on: &mut dyn FnMut(ProviderEvent)) -> Result<Finish, AgentError> {
        let start = Instant::now();
        self.requests.lock().unwrap().push(req.clone());
        let step = self.next_step(&req);
        let delay = step.delay_ms.map(Duration::from_millis).unwrap_or(self.delay);
        let mut ttft = None;
        let mut has_calls = false;
        let mut index = 0u32;
        let mut completion = 0u32;
        for ev in step.events {
            if !delay.is_zero() {
                // Sleep in small slices so cancel is honoured promptly mid-stream.
                let until = Instant::now() + delay;
                while Instant::now() < until {
                    if cancel.is_cancelled() {
                        return Err(AgentError::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(2).min(until - Instant::now()));
                }
            }
            if cancel.is_cancelled() {
                return Err(AgentError::Cancelled);
            }
            ttft.get_or_insert_with(|| start.elapsed());
            completion += 1;
            if let ProviderEvent::ToolCall(c) = &ev {
                has_calls = true;
                on(ProviderEvent::ToolCallStarted { index, name: c.name.clone() });
                index += 1;
            }
            on(ev);
        }
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        if let Some(e) = step.error {
            return Err(e);
        }
        let reason = step.finish.unwrap_or(if has_calls { FinishReason::ToolCalls } else { FinishReason::Stop });
        let prompt = crate::tokens::estimate_msgs(&req.messages) as u32;
        Ok(Finish { reason, usage: Some(Usage { prompt_tokens: prompt, completion_tokens: completion, reused_tokens: 0 }), ttft })
    }
}
