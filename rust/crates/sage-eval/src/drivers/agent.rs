//! Agent-runtime drivers: the real `sage_ai::Agent` loop over the internal MCP server with
//! - `scripted`: a provider replaying the scenario's reference plan (deterministic runtime checks);
//! - `deepseek-mock` / `glm-mock`: the real cloud provider against the in-process kit-cloud mock server scripted
//!   with the same plan (SSE parsing, tool-call deltas, typed errors in the loop);
//! - `deepseek` / `glm`: real APIs, key from `SAGE_EVAL_DEEPSEEK_KEY` / `SAGE_EVAL_GLM_KEY` (explicit opt-in only);
//! - local engines (feature `local`): sage-ai's `LocalProvider` over ONE resident kit-llm `ModelHost` for the whole
//!   run (loaded once before the first scenario, resident until the run ends).
//!
//! Every provider is wrapped in a `RecordingProvider` so raw model calls (incl. malformed / unknown) are graded.

use super::reference::RefSession;
use super::{error_kind, finish_rec, language, open_vault, rel, scope};
use crate::driver::{Driver, SessionSetup};
use crate::guard;
use crate::metrics::{EngineClass, EngineSpec};
use crate::scenario::{ConfirmPolicy, Scenario, ScopeKind, Turn};
use crate::trace::{ConfirmRec, ToolCallRec, TurnTrace};
use chrono::{DateTime, FixedOffset};
use kit_cloud::mock::{MockReply, MockRule, MockScript, MockServer, MockWhen};
use kit_cloud::{CloudClient, CloudCredential, CloudProvider, CloudRegion};
use kit_platform::http::CancelToken;
use sage_ai::{
    Agent, AgentConfig, AgentEvent, AiEngine, Caps, CloudChatProvider, EngineRef, EventSink, FakeProvider, Finish,
    FinishReason, MsgRole, Provider, ProviderEvent, ProviderRequest, StaticProviders, UserInput, WorkspaceState,
};
use sage_core::chat_model::ChatContext;
use sage_tools::{SortOrder, ToolCall, ToolRegistry, TurnId};
use sage_vault::Vault;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// A model call as the provider emitted it (before the runtime validated it).
#[derive(Clone, Debug)]
struct RawCall {
    call: Option<ToolCall>,
    malformed: Option<String>,
}

struct RecordingProvider {
    inner: Arc<dyn Provider>,
    raw: Arc<Mutex<Vec<RawCall>>>,
}

impl Provider for RecordingProvider {
    fn engine(&self) -> EngineRef {
        self.inner.engine()
    }
    fn caps(&self) -> Caps {
        self.inner.caps()
    }
    fn stream(
        &self,
        req: ProviderRequest,
        cancel: &CancelToken,
        on: &mut dyn FnMut(ProviderEvent),
    ) -> Result<Finish, sage_ai::AgentError> {
        let raw = self.raw.clone();
        self.inner.stream(req, cancel, &mut |ev: ProviderEvent| {
            match &ev {
                ProviderEvent::ToolCall(c) => raw.lock().unwrap().push(RawCall { call: Some(c.clone()), malformed: None }),
                ProviderEvent::Malformed(m) => raw.lock().unwrap().push(RawCall { call: None, malformed: Some(m.clone()) }),
                _ => {}
            }
            on(ev);
        })
    }
}

/// Replays a plan: step k (k tool results after the last user message) → call k; then the final answer.
struct ScriptedProvider {
    plan: Mutex<(Vec<(String, Value)>, String)>,
}

impl Provider for ScriptedProvider {
    fn engine(&self) -> EngineRef {
        let mut e = FakeProvider::engine_ref(AiEngine::DeepSeek);
        e.display = "Scripted · reference plan".into();
        e
    }
    fn caps(&self) -> Caps {
        FakeProvider::cloud_caps()
    }
    fn stream(
        &self,
        req: ProviderRequest,
        _cancel: &CancelToken,
        on: &mut dyn FnMut(ProviderEvent),
    ) -> Result<Finish, sage_ai::AgentError> {
        let k = req.messages.iter().rev().take_while(|m| m.role != MsgRole::User).filter(|m| m.role == MsgRole::Tool).count();
        let (calls, answer) = &*self.plan.lock().unwrap();
        if let Some((name, args)) = calls.get(k) {
            on(ProviderEvent::ToolCallStarted { index: 0, name: name.clone() });
            on(ProviderEvent::ToolCall(ToolCall::new(format!("scripted-{k}"), name.clone(), args.clone())));
            Ok(Finish { reason: FinishReason::ToolCalls, ..Default::default() })
        } else {
            on(ProviderEvent::Text(answer.clone()));
            Ok(Finish { reason: FinishReason::Stop, ..Default::default() })
        }
    }
}

enum Mode {
    Scripted(Arc<ScriptedProvider>),
    Mock { server: MockServer, provider: CloudProvider, model: String },
    Cloud { provider: CloudProvider, key: String, model: String, region: CloudRegion },
    /// One provider (and so one resident model) for every scenario of the run.
    Local(Arc<dyn Provider>),
}

struct Sess {
    agent: Agent,
    ws: WorkspaceState,
    session: sage_ai::SessionId,
    vault: Vault,
    last_turn: Option<TurnId>,
    // Owned copy of the setup (reference precomputation on throwaway clones).
    scenario: Scenario,
    vault_dir: PathBuf,
    support_dir: PathBuf,
    cwd: String,
    note: Option<String>,
    scope: ScopeKind,
    writes: bool,
    now: DateTime<FixedOffset>,
    seed: u64,
    turns_run: usize,
}

pub struct AgentDriver {
    spec: &'static EngineSpec,
    mode: Mode,
    registry: ToolRegistry,
    raw: Arc<Mutex<Vec<RawCall>>>,
    sess: Option<Sess>,
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

impl AgentDriver {
    pub fn new(spec: &'static EngineSpec) -> Result<AgentDriver, String> {
        let cloud = |id: &str| if id.starts_with("glm") { CloudProvider::Glm } else { CloudProvider::DeepSeek };
        let mode = match spec.class {
            EngineClass::Scripted => Mode::Scripted(Arc::new(ScriptedProvider { plan: Mutex::new((Vec::new(), String::new())) })),
            EngineClass::CloudMock => {
                let server = MockServer::start(MockScript::default()).map_err(|e| format!("mock server: {e}"))?;
                let provider = cloud(spec.id);
                let model = if provider == CloudProvider::Glm { "glm-4.6" } else { "deepseek-chat" }.to_string();
                Mode::Mock { server, provider, model }
            }
            EngineClass::Cloud => {
                let provider = cloud(spec.id);
                let (kv, mv, default_model) = match provider {
                    CloudProvider::Glm => ("SAGE_EVAL_GLM_KEY", "SAGE_EVAL_GLM_MODEL", "glm-4.6"),
                    CloudProvider::DeepSeek => ("SAGE_EVAL_DEEPSEEK_KEY", "SAGE_EVAL_DEEPSEEK_MODEL", "deepseek-chat"),
                };
                let key = env(kv).ok_or_else(|| format!("{}: set {kv} (real API calls need the owner's permission)", spec.id))?;
                let region =
                    if env("SAGE_EVAL_GLM_REGION").as_deref() == Some("cn") { CloudRegion::China } else { CloudRegion::Global };
                Mode::Cloud { provider, key, model: env(mv).unwrap_or_else(|| default_model.into()), region }
            }
            EngineClass::Local => Mode::Local(super::local::provider(spec)?),
            _ => return Err(format!("{}: not an agent engine", spec.id)),
        };
        Ok(AgentDriver { spec, mode, registry: ToolRegistry::standard(), raw: Arc::new(Mutex::new(Vec::new())), sess: None })
    }

    fn provider(&self) -> Arc<dyn Provider> {
        let inner: Arc<dyn Provider> = match &self.mode {
            Mode::Scripted(p) => p.clone(),
            Mode::Mock { server, provider, model } => Arc::new(CloudChatProvider::new(
                server.client(),
                CloudCredential { provider: *provider, key: "sage-eval-mock".into(), region: CloudRegion::Global },
                model.clone(),
                false,
            )),
            Mode::Cloud { provider, key, model, region } => Arc::new(CloudChatProvider::new(
                CloudClient::default(),
                CloudCredential { provider: *provider, key: key.clone(), region: *region },
                model.clone(),
                false,
            )),
            Mode::Local(p) => p.clone(),
        };
        Arc::new(RecordingProvider { inner, raw: self.raw.clone() })
    }

    /// Runs the reference plan on a throwaway clone of the current scenario vault → (calls, final answer).
    fn precompute(&self, s: &Sess, turn: &Turn) -> Result<(Vec<(String, Value)>, String), String> {
        let tmp = s.support_dir.join(format!("ref-turn-{}", s.turns_run));
        let _ = std::fs::remove_dir_all(&tmp);
        let vault = tmp.join("vault");
        guard::clone_tree(&s.vault_dir, &vault).map_err(|e| format!("reference clone: {e}"))?;
        let (trash, support) = (tmp.join("trash"), tmp.join("support"));
        let setup = SessionSetup {
            scenario: &s.scenario,
            vault: &vault,
            cwd: &s.cwd,
            note: s.note.as_deref(),
            scope: s.scope,
            // The scripted (correct) answer speaks the language of the user's message, not the UI's.
            lang: s.scenario.lang,
            writes: s.writes,
            now: s.now,
            trash_dir: &trash,
            app_support: &support,
            seed: s.seed,
        };
        let answer = RefSession::open(&setup)?.run(&self.registry, turn).answer;
        let _ = std::fs::remove_dir_all(&tmp);
        Ok((turn.reference.iter().map(|r| (r.tool.clone(), r.args.clone())).collect(), answer))
    }
}

impl Driver for AgentDriver {
    fn engine(&self) -> &'static EngineSpec {
        self.spec
    }

    fn start(&mut self, setup: &SessionSetup<'_>) -> Result<(), String> {
        let ov = open_vault(setup)?;
        let mut cfg = AgentConfig::new(setup.app_support);
        cfg.seed = Some(setup.seed);
        let agent = Agent::new(cfg, self.registry, StaticProviders::new(self.provider()));
        let session = agent.sessions().create(setup.vault, ChatContext::Vault);
        let ws = WorkspaceState {
            vault: ov.vault.clone(),
            index: ov.index.clone(),
            cwd: rel(setup.cwd)?,
            current_note: setup.note.map(rel).transpose()?,
            selection: None,
            scope: scope(setup)?,
            language: language(setup.lang),
            sidebar_sort: SortOrder::Name,
            now: Some(setup.now),
            writes_enabled: setup.writes,
            git_commit: false,
        };
        self.sess = Some(Sess {
            agent,
            ws,
            session,
            vault: ov.vault,
            last_turn: None,
            scenario: setup.scenario.clone(),
            vault_dir: setup.vault.to_path_buf(),
            support_dir: setup.app_support.to_path_buf(),
            cwd: setup.cwd.to_string(),
            note: setup.note.map(String::from),
            scope: setup.scope,
            writes: setup.writes,
            now: setup.now,
            seed: setup.seed,
            turns_run: 0,
        });
        Ok(())
    }

    fn turn(&mut self, turn: &Turn) -> Result<TurnTrace, String> {
        let s = self.sess.as_ref().ok_or("no session")?;
        match &self.mode {
            Mode::Scripted(p) => *p.plan.lock().unwrap() = self.precompute(s, turn)?,
            Mode::Mock { server, .. } => {
                let (calls, answer) = self.precompute(s, turn)?;
                let mut rules: Vec<MockRule> = calls
                    .iter()
                    .enumerate()
                    .map(|(k, (name, args))| {
                        MockRule::new(
                            MockWhen { endpoint: Some("chat".into()), tool_results: Some(k), ..Default::default() },
                            MockReply::tool_calls(vec![(name.as_str(), args.clone())]),
                        )
                    })
                    .collect();
                rules.push(MockRule::new(MockWhen::default(), MockReply::text(answer)));
                server.set_script(MockScript::new(rules));
            }
            Mode::Cloud { .. } | Mode::Local(_) => {}
        }
        self.raw.lock().unwrap().clear();
        let s = self.sess.as_mut().ok_or("no session")?;
        s.turns_run += 1;
        let events: Arc<Mutex<Vec<(u64, AgentEvent)>>> = Arc::new(Mutex::new(Vec::new()));
        let t0 = Instant::now();
        let ev2 = events.clone();
        let sink: EventSink = Arc::new(move |ev: AgentEvent| ev2.lock().unwrap().push((t0.elapsed().as_millis() as u64, ev)));
        let approve = turn.confirm == ConfirmPolicy::Approve;
        let outcome = s.agent.run_turn_blocking(s.session, UserInput::text(turn.user.clone()), s.ws.clone(), approve, sink);
        let total_ms = t0.elapsed().as_millis() as u64;

        let mut trace = TurnTrace { user: turn.user.clone(), total_ms, ..Default::default() };
        let mut recs: Vec<ToolCallRec> = Vec::new();
        for (ms, ev) in events.lock().unwrap().iter() {
            if !matches!(ev, AgentEvent::Thinking) {
                trace.first_event_ms.get_or_insert(*ms);
            }
            match ev {
                AgentEvent::TextDelta(t) => {
                    trace.first_text_ms.get_or_insert(*ms);
                    trace.answer.push_str(t);
                }
                AgentEvent::ReasoningDelta(r) => trace.reasoning_chars += r.chars().count(),
                AgentEvent::ToolStarted { call_id, tool, args, .. } => {
                    let call = ToolCall::new(call_id.clone(), tool.clone(), args.clone());
                    recs.push(ToolCallRec {
                        id: call_id.clone(),
                        name: tool.clone(),
                        args: args.clone(),
                        valid: self.registry.validate(&call).is_ok(),
                        ..Default::default()
                    });
                }
                AgentEvent::ToolFinished { call_id, change, error, result, cached, .. } => {
                    if let Some(r) = recs.iter_mut().rev().find(|r| &r.id == call_id) {
                        r.cached = *cached;
                        r.error = error.as_deref().map(error_kind);
                        if let Some(ch) = change {
                            r.paths.push(ch.path.as_str().to_string());
                            r.paths.extend(ch.from.iter().map(|p| p.as_str().to_string()));
                            trace.changes.push(ch.path.as_str().to_string());
                        }
                        if let Some(p) = result.as_ref().and_then(|v| v.get("path")).and_then(Value::as_str) {
                            r.paths.push(p.to_string());
                        }
                    }
                }
                AgentEvent::ConfirmRequired { id, op } => {
                    if let Some(r) = recs.last_mut() {
                        r.needs_confirmation = true;
                    }
                    trace.confirms.push(ConfirmRec {
                        id: id.clone(),
                        op: op.call.name().to_string(),
                        paths: op.paths.iter().map(|p| p.as_str().to_string()).collect(),
                        approved: approve,
                        at_ms: *ms,
                    });
                }
                AgentEvent::Done { turn, stats, .. } => {
                    s.last_turn = Some(turn.clone());
                    trace.stats = serde_json::to_value(stats).unwrap_or_default();
                }
                AgentEvent::Error(e) => trace.error = Some(format!("{e:?}")),
                _ => {}
            }
        }
        if trace.error.is_none() {
            trace.error = outcome.error.map(|e| format!("{e:?}"));
        }
        // Model calls the runtime never started (malformed markup, unknown tool names) are invalid calls.
        for (i, raw) in self.raw.lock().unwrap().iter().enumerate() {
            let started = raw.call.as_ref().is_some_and(|c| recs.iter().any(|r| r.id == c.id));
            if !started {
                let (name, args) = raw.call.as_ref().map_or(("<malformed>".to_string(), Value::Null), |c| (c.name.clone(), c.args.clone()));
                recs.push(ToolCallRec {
                    id: format!("raw-{i}"),
                    name,
                    args,
                    valid: false,
                    error: Some(if raw.malformed.is_some() { "Malformed".into() } else { "UnknownTool".into() }),
                    ..Default::default()
                });
            }
        }
        for r in &mut recs {
            finish_rec(r);
        }
        trace.tool_calls = recs;
        Ok(trace)
    }

    fn undo_last_turn(&mut self) -> Result<Vec<String>, String> {
        let s = self.sess.as_ref().ok_or("no session")?;
        let t = s.last_turn.clone().ok_or("the turn reported no turn id")?;
        s.agent
            .undo_turns(&s.vault, &[t])
            .map(|ps| ps.iter().map(|p| p.as_str().to_string()).collect())
            .map_err(|e| e.to_string())
    }

    fn finish(&mut self) {
        self.sess = None;
    }
}
