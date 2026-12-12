//! The agent loop (specs/02 C1–C6, ARCHITECTURE §6.9 invariants):
//! - real multi-turn messages, history bounded by tokens (most recent turns), compaction at 80 %;
//! - `workspace_block` regenerated every turn; tools only through the internal MCP server
//!   (`tools/list` → definitions, `tools/call` → results) bound to this turn's `ToolCtx`;
//! - attachments and (small models) obvious read intents pre-run before the model call;
//! - per-step tool subsets for small models; ≤ 16 calls + wall-time budget; schema failure → one
//!   repair round, then a forced answer; repeated identical calls served from the server's cache;
//! - streaming everywhere, sanitized visible text; always ends with visible text or a typed error;
//! - cancel never falls back; cloud errors end the turn (`answer_locally` is the user's choice);
//! - one git commit per answer that changed notes (when enabled).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use kit_platform::http::CancelToken;
use sage_core::localization::AppLanguage;
use sage_core::tasks::{AITaskKey, AITaskRoute};
use sage_tools::mcp::{InternalServer, TurnBinding};
use sage_tools::{ChangeRecord, Permissions, ToolError, ToolFilter, ToolOutcome, ToolSpec, TurnId};
use serde_json::{Value, json};

use crate::agent::{Agent, ContextUsage, EventSink, InlineDoc, TaskEvent, TurnOutcome, WorkspaceState};
use crate::engine::{AiEngine, EngineRef};
use crate::error::AgentError;
use crate::events::{AgentEvent, MessageFolder};
use crate::history;
use crate::grounded;
use crate::prompt::{self, ForceReason, InlineAction};
use crate::provider::{ChatMsg, FinishReason, Provider, ProviderEvent, ProviderRequest, ToolCall, ToolChoice, ToolDef};
use crate::route;
use crate::linkfix::LinkFixer;
use crate::sanitize::Sanitizer;
use crate::sessions::{Attachment, Mention, Message, MessageId, Session, SessionId, TurnStats};
use crate::tokens;

/// Lines of a mentioned note injected as its pre-run `read` (first page).
const MENTION_READ_LINES: u64 = 200;
/// Attachments may use at most this share of the context (specs/06 §6.2).
const ATTACH_SHARE: f32 = 0.25;
/// Repairs allowed per turn before the forced answer (R19: one retry).
const MAX_SCHEMA_FAILURES: u32 = 2;
/// A routed folder listing shows a small model every entry of a folder with at most [`LIST_ALL_MAX`] entries,
/// else the first [`LIST_PAGE`] (it answers with all it is shown; the rest stays paged, the result says so).
const LIST_ALL_MAX: u64 = 15;
const LIST_PAGE: u64 = 10;

pub(crate) enum Choice {
    Current,
    Engine(AiEngine),
    Local { instead_of: Option<EngineRef> },
}

pub(crate) struct RunSpec {
    pub session: SessionId,
    pub user_msg: MessageId,
    pub answer_id: MessageId,
    pub ws: WorkspaceState,
    pub choice: Choice,
    pub on: EventSink,
    pub cancel: CancelToken,
    pub confirm_rx: mpsc::Receiver<(String, bool)>,
}

/// Folds every event into the persisted answer and forwards it to the UI.
struct Emitter {
    folder: MessageFolder,
    on: EventSink,
    first_event: Option<Instant>,
}

impl Emitter {
    fn emit(&mut self, ev: AgentEvent) {
        if self.first_event.is_none() && matches!(ev, AgentEvent::TextDelta(_) | AgentEvent::ReasoningDelta(_) | AgentEvent::ToolStarted { .. }) {
            self.first_event = Some(Instant::now());
        }
        self.folder.apply(&ev);
        (self.on)(ev);
    }
}

fn resolve(agent: &Agent, choice: &Choice) -> Result<Arc<dyn Provider>, AgentError> {
    let src = &agent.0.providers;
    match choice {
        Choice::Current => src.current(),
        Choice::Engine(e) => src.for_engine(*e),
        Choice::Local { .. } => src.local(),
    }
}

fn now_of(ws: &WorkspaceState) -> chrono::DateTime<chrono::FixedOffset> {
    ws.now.unwrap_or_else(|| chrono::Local::now().fixed_offset())
}

/// Direct entries of the folder a routed `list` names (cwd-relative first, then from the vault root; `None` when
/// the path does not resolve exactly — the tool's own resolution may still find it).
fn listing_size(ws: &WorkspaceState, path: Option<&str>) -> Option<u64> {
    let p = path.unwrap_or(".").trim();
    let snap = ws.vault.snapshot();
    let mut cands = Vec::new();
    if !p.starts_with('/') {
        cands.push(format!("{}/{p}", ws.cwd.as_str()));
    }
    cands.push(p.to_string());
    cands.iter().filter_map(|c| sage_vault::RelPath::new(c).ok()).find_map(|r| {
        let n = snap.node(snap.find(&r)?);
        n.is_folder().then(|| u64::from(n.direct_notes) + u64::from(n.direct_folders))
    })
}

/// The internal MCP server bound to one turn: every call knows the vault, cwd, current note, scope,
/// permissions, journal turn (ARCHITECTURE §6.5) and the answer language of the turn.
pub(crate) fn bind_server(agent: &Agent, ws: &WorkspaceState, language: AppLanguage, turn: TurnId, session: SessionId, cancel: &CancelToken) -> InternalServer {
    let mut b = TurnBinding::new(ws.vault.clone(), ws.index.clone(), now_of(ws));
    b.journal = agent.journal(&ws.vault);
    b.cwd = ws.cwd.clone();
    b.current_note = ws.current_note.clone();
    b.selection = ws.selection.clone();
    b.scope = ws.scope.clone();
    b.permissions = Permissions::InApp { writes: ws.writes_enabled };
    b.turn = Some(turn);
    b.session = Some(session.to_string());
    b.language = language;
    b.sidebar_sort = ws.sidebar_sort;
    b.cancel = cancel.clone();
    InternalServer::new(*agent.tools(), b)
}

/// Text of an MCP `CallToolResult` for error messages outside the loop.
pub(crate) fn result_text(v: &Value) -> String {
    mcp_text(v)
}

pub(crate) fn run(agent: &Agent, spec: RunSpec) -> TurnOutcome {
    let t0 = Instant::now();
    let store = agent.sessions().clone();
    let mut answer = Message::assistant();
    answer.id = spec.answer_id;
    let mut em = Emitter { folder: MessageFolder::new(answer), on: spec.on.clone(), first_event: None };
    let session = match store.load_arc(spec.session) {
        Ok(s) => s,
        Err(e) => {
            let err = AgentError::Internal(format!("chat unavailable: {e}"));
            em.emit(AgentEvent::Error(err.clone()));
            return TurnOutcome { session: Some(spec.session), message: em.folder.into_message(), error: Some(err) };
        }
    };
    let key = Agent::task_key(&session.context);
    agent.emit_task(TaskEvent::Started {
        key: key.clone(),
        label: session.context.history_path(Some(spec.ws.vault.root())),
        route: AITaskRoute::OpenChat(session.context.clone()),
    });

    let turn_id = TurnId::new();
    let result = match resolve(agent, &spec.choice) {
        Ok(provider) => {
            {
                let m = em.folder.message_mut();
                m.engine = Some(provider.engine());
                m.turn = Some(turn_id.clone());
                if let Choice::Local { instead_of } = &spec.choice {
                    m.instead_of = instead_of.clone();
                }
            }
            let mut t = Turn::new(agent, &spec, &session, provider, turn_id.clone(), t0);
            let r = t.run(&mut em);
            // Every exit path (done, error, cancel) keeps what the model already did, for follow-ups (R3).
            em.folder.message_mut().wire = std::mem::take(&mut t.wire);
            let changes = std::mem::take(&mut t.changes);
            let labels = std::mem::take(&mut t.change_labels);
            let stats = t.stats(em.first_event);
            let commit = if changes.is_empty() { None } else { commit(&spec.ws, &changes, &labels) };
            let mut engine = t.provider.engine();
            if r.is_ok() && t.steps == 0 {
                // A direct lookup was answered by the vault, without generating tokens.
                engine.display = match t.lang {
                    AppLanguage::Ru => "Sage · Хранилище",
                    AppLanguage::En => "Sage · Vault",
                }.into();
                em.folder.message_mut().engine = Some(engine.clone());
            }
            r.map(|()| (engine, changes, stats, commit))
        }
        Err(e) => Err(e),
    };
    let error = match result {
        Ok((engine, changes, stats, commit)) => {
            em.emit(AgentEvent::Done { engine, turn: turn_id, changes, stats, commit });
            agent.emit_task(TaskEvent::Finished(key));
            None
        }
        Err(e) => {
            em.emit(AgentEvent::Error(e.clone()));
            agent.emit_task(if e == AgentError::Cancelled { TaskEvent::Cancelled(key) } else { TaskEvent::Failed(key) });
            Some(e)
        }
    };
    let message = em.folder.into_message();
    if let Err(e) = store.upsert(spec.session, message.clone()) {
        kit_platform::log::Logger::new("agent").error(&format!("answer not saved: {e}"));
    }
    log_stats(&message);
    TurnOutcome { session: Some(spec.session), message, error }
}

fn log_stats(m: &Message) {
    if let Some(s) = &m.stats {
        kit_platform::log::Logger::new("agent").debug(&format!(
            "turn ttft={}ms total={}ms steps={} calls={} prefill={} reused={}",
            s.ttft_ms, s.total_ms, s.steps, s.tool_calls, s.prefill_tokens, s.reused_tokens
        ));
    }
}

/// `Sage · AI · <summary>` with exactly the changed paths (old and new for moves/renames).
fn commit(ws: &WorkspaceState, changes: &[ChangeRecord], labels: &[String]) -> Option<String> {
    if !ws.git_commit {
        return None;
    }
    let git = ws.vault.git();
    if !git.is_repository() {
        return None;
    }
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    for c in changes {
        for p in std::iter::once(&c.path).chain(c.from.iter()).chain(c.also.iter()) {
            if seen.insert(p.clone()) {
                paths.push(p.clone());
            }
        }
    }
    let mut summary = labels.join("; ");
    if summary.chars().count() > 72 {
        summary = summary.chars().take(71).collect::<String>() + "…";
    }
    match git.commit_paths(&paths, &format!("Sage · AI · {summary}")) {
        Ok(hash) => hash,
        Err(e) => {
            kit_platform::log::Logger::new("agent").error(&format!("AI commit failed: {e}"));
            None
        }
    }
}

struct Turn<'a> {
    agent: &'a Agent,
    spec: &'a RunSpec,
    session: &'a Session,
    provider: Arc<dyn Provider>,
    server: InternalServer,
    specs: HashMap<&'static str, &'static ToolSpec>,
    t0: Instant,
    paused: Duration,
    steps: u32,
    tool_calls: u32,
    schema_failures: u32,
    /// Identical calls served from the server's repeat cache this turn (a loop sign).
    repeats: u32,
    /// Structured result of the last executed call (`None` = error / confirmation / unknown tool).
    last_data: Option<Value>,
    last_error: Option<ToolError>,
    declined: bool,
    prefill: u32,
    reused: u32,
    changes: Vec<ChangeRecord>,
    change_labels: Vec<String>,
    /// Model-facing exchange of this answer (persisted as `Message.wire`).
    wire: Vec<ChatMsg>,
    call_ids: HashSet<String>,
    /// Answer language of this turn: the user's message language, else the UI language.
    lang: AppLanguage,
}

impl<'a> Turn<'a> {
    fn new(agent: &'a Agent, spec: &'a RunSpec, session: &'a Session, provider: Arc<dyn Provider>, turn: TurnId, t0: Instant) -> Turn<'a> {
        // The answer follows the language of the user's message; the UI language only when it is unclear.
        let lang = session
            .message_index(spec.user_msg)
            .map_or(spec.ws.language, |i| prompt::reply_language(&session.messages[i].text, spec.ws.language));
        let server = bind_server(agent, &spec.ws, lang, turn, spec.session, &spec.cancel);
        let specs = agent.tools().specs(&ToolFilter::all()).into_iter().map(|s| (s.name, s)).collect();
        Turn {
            agent,
            spec,
            session,
            provider,
            server,
            specs,
            t0,
            paused: Duration::ZERO,
            steps: 0,
            tool_calls: 0,
            schema_failures: 0,
            repeats: 0,
            last_data: None,
            last_error: None,
            declined: false,
            prefill: 0,
            reused: 0,
            changes: Vec::new(),
            change_labels: Vec::new(),
            wire: Vec::new(),
            call_ids: HashSet::new(),
            lang,
        }
    }

    fn stats(&self, first: Option<Instant>) -> TurnStats {
        TurnStats {
            ttft_ms: first.map(|f| f.duration_since(self.t0).as_millis() as u64).unwrap_or(0),
            total_ms: self.t0.elapsed().as_millis() as u64,
            steps: self.steps,
            tool_calls: self.tool_calls,
            prefill_tokens: self.prefill,
            reused_tokens: self.reused,
        }
    }

    fn cancelled(&self) -> Result<(), AgentError> {
        if self.spec.cancel.is_cancelled() { Err(AgentError::Cancelled) } else { Ok(()) }
    }

    /// Tool definitions offered this step, rendered from the MCP `tools/list` of the bound server.
    fn tool_defs(&self, filter: &ToolFilter) -> Vec<ToolDef> {
        let small = self.provider.caps().small_model;
        self.server
            .definitions(filter)
            .iter()
            .filter_map(|d| {
                let name = d.get("name")?.as_str()?;
                Some(match self.specs.get(name) {
                    Some(s) => ToolDef {
                        name: s.name.to_string(),
                        description: if small { s.summary.to_string() } else { s.description.to_string() },
                        parameters: s.params.clone(),
                        path_params: s.path_params.iter().map(|p| p.to_string()).collect(),
                        new_path_params: s.new_path_params.iter().map(|p| p.to_string()).collect(),
                    },
                    None => ToolDef {
                        name: name.to_string(),
                        description: d.get("description").and_then(Value::as_str).unwrap_or_default().to_string(),
                        parameters: d.get("inputSchema").cloned().unwrap_or_else(|| json!({"type": "object"})),
                        path_params: Vec::new(),
                        new_path_params: Vec::new(),
                    },
                })
            })
            .collect()
    }

    fn path_candidates(&self) -> Option<Arc<Vec<String>>> {
        if !self.provider.caps().grammar {
            return None;
        }
        let snap = self.spec.ws.vault.snapshot();
        let out: Vec<String> = snap
            .nodes()
            .filter(|(id, _)| *id != snap.root)
            .map(|(_, n)| if n.is_folder() { format!("{}/", n.path.as_str()) } else { n.path.as_str().to_string() })
            .collect();
        Some(Arc::new(out))
    }

    fn run(&mut self, em: &mut Emitter) -> Result<(), AgentError> {
        let ws = &self.spec.ws;
        let caps = self.provider.caps();
        let ctx_tokens = caps.context_tokens as usize;
        let cfg = &self.agent.config().clone();
        let user_idx = self
            .session
            .message_index(self.spec.user_msg)
            .ok_or_else(|| AgentError::Internal("user message missing".into()))?;
        let user = &self.session.messages[user_idx];
        let prior = &self.session.messages[..user_idx];
        let prev_user = prior.iter().rev().find(|m| m.role == crate::sessions::Role::User).map(|m| m.text.as_str());

        // System prompt + workspace (regenerated every turn, R4/R5).
        let ws_budget = if caps.small_model { cfg.workspace_tokens_small } else { cfg.workspace_tokens_cloud };
        let workspace = self.server.workspace_block(ws_budget);
        let base = if caps.small_model { prompt::system_small(self.lang) } else { prompt::system_full(self.lang) };
        let few_shot = if caps.small_model && route::needs_examples(&user.text) { prompt::few_shot() } else { Vec::new() };
        let user_text = history::user_content(user);
        let fixed = tokens::estimate(&base)
            + tokens::estimate(&workspace)
            + tokens::estimate_msgs(&few_shot)
            + tokens::estimate(&user_text)
            + cfg.max_tokens as usize;

        // Compaction at ≥ 80 % (specs/06 §6.5).
        let mut summary_override: Option<(usize, String)> = None;
        if (fixed + history::full_tokens(prior)) as f32 >= cfg.compact_at * ctx_tokens as f32 {
            let keep = (cfg.keep_after_compaction * ctx_tokens as f32) as usize;
            if let Some((from, split)) = history::compaction_split(prior, keep) {
                self.cancelled()?;
                match summarize(self.provider.as_ref(), &history::summary_input(prior, from, split), ws.language, cfg.seed, &self.spec.cancel) {
                    Ok(text) => {
                        em.emit(AgentEvent::Compacted { compacted: split as u32, text: text.clone() });
                        summary_override = Some((split, text));
                    }
                    Err(AgentError::Cancelled) => return Err(AgentError::Cancelled),
                    // The budget trim below still bounds the request.
                    Err(_) => {}
                }
            }
        }
        let budget = ctx_tokens.saturating_sub(fixed);
        let hist = match summary_override {
            Some((n, t)) => history::build_from(prior, n, Some(t), budget),
            None => history::build(prior, budget),
        };
        let mut system = base;
        if let Some(s) = &hist.summary {
            system.push_str(&prompt::summary_section(s));
        }
        // Small local models: the per-turn workspace goes LAST (with the current user message), so the stable
        // part (system, tools — Qwen3 renders the system text before the tools —, few-shot, history) stays a
        // reusable prefix across steps and turns. Cloud models keep it in the system prompt.
        let user_msg = if caps.small_model {
            format!("{}\n{user_text}", prompt::workspace_section(&workspace).trim_start())
        } else {
            system.push_str(&prompt::workspace_section(&workspace));
            user_text
        };

        let mut messages = vec![ChatMsg::system(system)];
        messages.extend(few_shot);
        messages.extend(hist.msgs);
        messages.push(ChatMsg::user(user_msg));

        if let Some(err) = crate::command::blocked_destination(&user.text, &self.server.ctx()) {
            em.emit(AgentEvent::TextDelta(grounded::error(&err, self.lang).unwrap_or_else(|| grounded::unchanged(self.lang))));
            return Ok(());
        }
        // Pre-runs: attachments always; obvious reads for small models.
        let mut pre: Vec<(String, Value)> = user.attachments.iter().filter_map(attachment_call).collect();
        // «да» / "yes" right after a declined or still-pending confirmation: propose the same operation again (the user
        // confirms it once more) instead of letting the model claim it happened. Every engine.
        if pre.is_empty() && route::is_affirmative(&user.text) {
            let last_op = prior.iter().rev().find(|m| m.role == crate::sessions::Role::Assistant).and_then(|m| {
                m.parts.iter().rev().find_map(|p| match p {
                    crate::sessions::Part::Confirm { op, state, .. } if *state != crate::sessions::ConfirmState::Approved => Some(op),
                    _ => None,
                })
            });
            if let Some(op) = last_op {
                pre.push((op.call.name().to_string(), Value::Object(op.call.args().clone())));
            }
        }
        let direct = user.attachments.is_empty() && caps.small_model;
        if direct && pre.is_empty() && let Some(request) = crate::command::action(&user.text, &self.server.ctx()) {
            match request {
                Ok(c) => pre.push((c.name.to_owned(), c.args)),
                Err(err) => {
                    em.emit(AgentEvent::TextDelta(grounded::error(&err,self.lang).unwrap_or_else(|| grounded::unchanged(self.lang))));
                    return Ok(());
                }
            }
        }
        if direct && pre.is_empty() && let Some(request) = crate::transfer::Transfer::parse(&user.text) {
            match request.prepare(&self.server.ctx()) {
                Ok(Some(c)) => pre.push((c.name.to_owned(), c.args)),
                Ok(None) => {
                    em.emit(AgentEvent::TextDelta(match self.lang {
                        AppLanguage::Ru => "В этой папке нет заметок для переноса. Подпапки оставлены на месте.",
                        AppLanguage::En => "There are no notes in this folder to move. Subfolders were left in place.",
                    }.to_owned()));
                    return Ok(());
                }
                Err(err) => {
                    em.emit(AgentEvent::TextDelta(grounded::error(&err, self.lang).unwrap_or_else(|| grounded::unchanged(self.lang))));
                    return Ok(());
                }
            }
        }
        let paragraph = direct.then(|| crate::literal::Paragraph::parse(&user.text, ws.current_note.as_ref().map(|p| p.as_str()))).flatten();
        if let Some(p) = &paragraph {
            pre.push((p.read.name.into(), p.read.args.clone()));
        }
        let context_read = (direct && pre.is_empty()).then(|| route::conversation::read(&user.text, &self.server.ctx())).flatten();
        let literal_navigation = context_read.as_ref().is_some_and(|p| matches!(p.name, "list" | "get_context"));
        let open_summary = context_read.as_ref().is_some_and(|p| p.name == "read");
        let mut complete_summary = false;
        if pre.is_empty() && caps.small_model {
            let last = prior.iter().rev().find(|m| m.role == crate::sessions::Role::Assistant);
            let follow = context_read.or_else(|| last.and_then(|m| grounded::followup(&user.text, m)))
                .or_else(|| route::calendar(&user.text, &self.server.ctx()));
            let p = follow.map(|c| vec![c]).unwrap_or_else(||
                route::prerun(&user.text, now_of(ws).date_naive(), ws.current_note.as_ref().map(|p| p.as_str())));
            let p = if p.is_empty() { route::followup(&user.text, last.map(|m| m.text.as_str())).into_iter().collect() } else { p };
            pre = p
                .into_iter()
                .map(|p| {
                    let mut args = p.args;
                    if p.name == "search" && direct && grounded::simple(&user.text, "search") && args.get("limit").is_none() {
                        args["limit"] = json!(30);
                    }
                    // A routed "what is in folder X" answer lists every entry it is shown: show a readable page
                    // (the rest stays available via `offset`, the result says how many more there are).
                    if p.name == "list" && args.get("limit").is_none() {
                        match listing_size(ws, args.get("path").and_then(Value::as_str)) {
                            Some(n) if n <= LIST_ALL_MAX => {}
                            Some(_) => args["limit"] = json!(LIST_PAGE),
                            None => args["limit"] = json!(LIST_ALL_MAX),
                        }
                    }
                    (p.name.to_string(), args)
                })
                .collect();
        }
        if !pre.is_empty() {
            if direct && pre[0].0 == "get_context" && grounded::simple(&user.text, "get_context") {
                pre.truncate(1);
            }
            let calls: Vec<ToolCall> =
                pre.into_iter().enumerate().map(|(i, (name, args))| ToolCall { id: format!("pre_{i}"), name, args }).collect();
            let am = ChatMsg::assistant_calls("", calls.clone());
            messages.push(am.clone());
            self.wire.push(am);
            let cap_chars = ((ATTACH_SHARE * ctx_tokens as f32) as usize * 3) / calls.len().max(1);
            // «где я?»: the listing hint alone makes small models forget the open note.
            let where_q = calls.iter().any(|c| c.name == "get_context");
            for c in &calls {
                self.call_ids.insert(c.id.clone());
                let text = self.exec(c, true, em)?;
                let cut = text.chars().count() > cap_chars;
                let text = if cut {
                    format!("{}\n… (cut to fit the context; use read with offset_line for more)", text.chars().take(cap_chars).collect::<String>())
                } else {
                    text
                };
                self.wire.push(ChatMsg::tool(c, text.clone()));
                if self.declined {
                    em.emit(AgentEvent::TextDelta(grounded::declined(self.lang)));
                    return Ok(());
                }
                if direct && calls.len() == 1 && matches!(c.name.as_str(),"move"|"delete"|"rename"|"create_note"|"create_folder"|"append"|"add_tag") {
                    let answer = match &self.last_error {
                        Some(err) => grounded::error(err,self.lang),
                        None => self.last_data.as_ref().and_then(|d| crate::command::receipt(&c.name,d,self.lang)),
                    };
                    em.emit(AgentEvent::TextDelta(answer.unwrap_or_else(|| grounded::unchanged(self.lang))));
                    return Ok(());
                }
                if let Some(p) = &paragraph {
                    if let Some(err) = &self.last_error {
                        em.emit(AgentEvent::TextDelta(grounded::error(err, self.lang).unwrap_or_else(|| p.clarification(self.lang))));
                        return Ok(());
                    }
                    if p.is_edit() {
                        let Some(edit) = self.last_data.as_ref().and_then(|d| p.edit(d)) else {
                            em.emit(AgentEvent::TextDelta(p.clarification(self.lang)));
                            return Ok(());
                        };
                        let call = ToolCall::new("pre_edit", edit.name, edit.args);
                        let edited = self.exec(&call, true, em)?;
                        self.wire.push(ChatMsg::assistant_calls("", vec![call.clone()]));
                        self.wire.push(ChatMsg::tool(&call, edited));
                        let answer = match (self.last_error.as_ref(), self.changes.last()) {
                            (Some(err), _) => grounded::error(err, self.lang).unwrap_or_else(|| p.clarification(self.lang)),
                            (None, Some(change)) => {
                                let link = grounded::link(change.path.stem(), change.path.as_str(), false);
                                let prefix = p.read.args["line_prefix"].as_str().unwrap_or_default();
                                match self.lang {
                                    AppLanguage::Ru => format!("В заметке {link} изменён только абзац {prefix}."),
                                    AppLanguage::En => format!("Updated only paragraph {prefix} in {link}."),
                                }
                            }
                            _ => p.clarification(self.lang),
                        };
                        em.emit(AgentEvent::TextDelta(answer));
                        return Ok(());
                    }
                }
                if direct && calls.len() == 1 {
                    let result = if let Some(err) = &self.last_error {
                        grounded::error(err, self.lang)
                    } else if (literal_navigation || grounded::simple(&user.text, &c.name))
                        && (matches!(c.name.as_str(), "list" | "tree" | "get_context") || ws.index.ready())
                    {
                        self.last_data.as_ref().and_then(|d| grounded::render(&c.name, d, self.lang))
                    } else { None };
                    if let Some(answer) = result {
                        self.cancelled()?;
                        em.emit(AgentEvent::TextDelta(answer));
                        return Ok(());
                    }
                }
                // A short question about this note needs its body, not another lookup. Keep the
                // formatting instruction out of the tool data (small models quote it as a fact).
                // Partial reads must still allow the model to request the remaining lines.
                if open_summary && let Some(data) = self.last_data.as_ref() {
                    if data["size"].as_u64() == Some(0) {
                        em.emit(AgentEvent::TextDelta(match self.lang {
                            AppLanguage::Ru => "Открытая заметка пока пуста.",
                            AppLanguage::En => "The open note is empty.",
                        }.to_owned()));
                        return Ok(());
                    }
                    complete_summary = !cut && data["truncated"] == false;
                    messages.push(ChatMsg::tool(c, text));
                    messages.push(ChatMsg::user(match self.lang {
                        AppLanguage::En => "What is the open note about? In two short English sentences, explain the topics introduced at the start of the text and the main outcome, if any. Use only facts in the note.",
                        AppLanguage::Ru => "О чём открытая заметка? В двух коротких предложениях по-русски расскажи, какие темы обозначены в начале текста и к чему пришли, если есть итог. Используй только факты из заметки.",
                    }));
                    continue;
                }
                // The runtime decided this is a "what is in the folder" question: say how to answer right where
                // the small model reads it (it otherwise summarises large listings or drops the counts).
                let text = match self.last_data.as_ref().filter(|_| c.name == "list" && caps.small_model) {
                    Some(data) if where_q => format!(
                        "{text}{}{}",
                        prompt::where_answer_hint(ws.current_note.as_ref().map(|p| p.as_str())),
                        prompt::list_answer_hint(data, self.lang)
                    ),
                    Some(data) => format!("{text}{}", prompt::list_answer_hint(data, self.lang)),
                    None if c.name == "read" && caps.small_model && route::asks_for_summary(&user.text) => match self.lang {
                        AppLanguage::En => format!("{text}\n[Sage] In English, name the main subject and specific points from the note. Use complete sentences. Only use facts in the text."),
                        AppLanguage::Ru => format!("{text}\n[Sage] По-русски назови главную тему и конкретные вопросы из заметки. Пиши законченными предложениями. Опирайся только на текст."),
                    },
                    None if c.name == "read" && caps.small_model => match self.lang {
                        AppLanguage::En => format!("{text}\n[Sage] Answer the user's question in English, even if the note is in another language."),
                        AppLanguage::Ru => format!("{text}\n[Sage] Ответьте на вопрос пользователя по-русски, независимо от языка заметки."),
                    },
                    None => text,
                };
                messages.push(ChatMsg::tool(c, text));
            }
        }

        let filter = if caps.small_model { ToolFilter::intents(&route::intents(&user.text, prev_user)) } else { ToolFilter::all() };
        let (tools, paths) = if complete_summary { (Vec::new(), None) } else { (self.tool_defs(&filter), self.path_candidates()) };
        let step_temp = cfg.temperature.min(cfg.step_temperature);
        let mut force: Option<ForceReason> = None;

        loop {
            self.cancelled()?;
            if force.is_none() && (self.tool_calls >= cfg.max_tool_calls || self.t0.elapsed().saturating_sub(self.paused) > cfg.turn_wall_time) {
                force = Some(ForceReason::Budget);
            }
            let mut req_msgs = messages.clone();
            if let Some(r) = force {
                req_msgs.push(ChatMsg::user(prompt::force_final_note(r)));
            }
            let req = ProviderRequest {
                messages: req_msgs,
                tools: tools.clone(),
                tool_choice: if complete_summary || force.is_some() { ToolChoice::None } else { ToolChoice::Auto },
                temperature: if force.is_some() { cfg.temperature } else { step_temp },
                top_p: cfg.step_top_p,
                max_tokens: cfg.max_tokens,
                think: false,
                seed: cfg.seed,
                path_candidates: paths.clone(),
            };
            let step = self.stream_step(req, em)?;
            self.steps += 1;

            let had_text = !em.folder.message().text.trim().is_empty();
            if step.calls.is_empty() || complete_summary || force.is_some() {
                if step.malformed.is_some() && force.is_none() {
                    // Truncated / malformed call text: one repair round (R19).
                    self.schema_failures += 1;
                    if self.schema_failures >= MAX_SCHEMA_FAILURES {
                        force = Some(ForceReason::Repair);
                    } else {
                        messages.push(ChatMsg::assistant(step.visible.clone()));
                        messages.push(ChatMsg::user(format!(
                            "[Sage] Your tool call could not be parsed ({}). Call the tool again with valid arguments, or answer.",
                            step.malformed.as_deref().unwrap_or("malformed")
                        )));
                    }
                    continue;
                }
                if had_text {
                    return Ok(());
                }
                if step.finish == FinishReason::Length && force.is_none() {
                    self.schema_failures += 1;
                }
                match force {
                    None => {
                        force = Some(ForceReason::Empty);
                        continue;
                    }
                    Some(ForceReason::Budget) => return Err(AgentError::Budget),
                    Some(_) => return Err(AgentError::EmptyAnswer),
                }
            }

            // Tool calls.
            let calls: Vec<ToolCall> = step.calls.into_iter().enumerate().map(|(i, c)| self.unique_id(c, i)).collect();
            let mut am = ChatMsg::assistant_calls(step.visible.clone(), calls.clone());
            if !step.reasoning.is_empty() && self.provider.caps().reasoning {
                am.reasoning = Some(step.reasoning.clone());
            }
            messages.push(am.clone());
            self.wire.push(am);
            for c in &calls {
                let text = if self.declined {
                    "Not executed: the user declined a previous action.".to_owned()
                } else if self.tool_calls >= cfg.max_tool_calls {
                    "Not executed: the tool budget for this answer is used up.".to_string()
                } else {
                    self.tool_calls += 1;
                    self.exec(c, false, em)?
                };
                let tm = ChatMsg::tool(c, text);
                messages.push(tm.clone());
                self.wire.push(tm);
            }
            if self.declined {
                em.emit(AgentEvent::TextDelta(grounded::declined(self.lang)));
                return Ok(());
            }
            if self.schema_failures >= MAX_SCHEMA_FAILURES {
                force = Some(ForceReason::Repair);
            } else if force.is_none() && self.repeats >= if caps.small_model { 1 } else { 2 } {
                // The model is re-asking for a result it already has: answer from it now.
                force = Some(ForceReason::Repeat);
            }
        }
    }

    fn unique_id(&mut self, mut c: ToolCall, i: usize) -> ToolCall {
        if c.id.trim().is_empty() || self.call_ids.contains(&c.id) {
            c.id = format!("call_{}_{i}", self.steps);
        }
        self.call_ids.insert(c.id.clone());
        c
    }

    /// One provider call with streaming, sanitizing, link repair and event forwarding.
    fn stream_step(&mut self, req: ProviderRequest, em: &mut Emitter) -> Result<StepOut, AgentError> {
        let mut out = StepOut::default();
        let mut san = Sanitizer::new();
        let mut links = LinkFixer::new(self.spec.ws.vault.clone(), self.spec.ws.cwd.clone());
        let finish = {
            let out = &mut out;
            let san = &mut san;
            let links = &mut links;
            let mut on = |ev: ProviderEvent| match ev {
                ProviderEvent::Text(t) => {
                    let v = links.push(&san.push(&t));
                    if !v.is_empty() {
                        out.visible.push_str(&v);
                        em.emit(AgentEvent::TextDelta(v));
                    }
                }
                ProviderEvent::Reasoning(r) => {
                    out.reasoning.push_str(&r);
                    em.emit(AgentEvent::ReasoningDelta(r));
                }
                ProviderEvent::ToolCallStarted { .. } => {}
                ProviderEvent::ToolCall(c) => out.calls.push(c),
                ProviderEvent::Malformed(m) => out.malformed = Some(m),
            };
            self.provider.stream(req, &self.spec.cancel, &mut on)
        };
        let mut tail = links.push(&san.finish());
        tail.push_str(&links.finish());
        if !tail.is_empty() {
            out.visible.push_str(&tail);
            em.emit(AgentEvent::TextDelta(tail));
        }
        let finish = finish?;
        if let Some(u) = finish.usage {
            self.prefill += u.prompt_tokens.saturating_sub(u.reused_tokens);
            self.reused += u.reused_tokens;
        }
        out.finish = finish.reason;
        if self.spec.cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        Ok(out)
    }

    /// Run one call through the internal MCP server; returns the text the model sees.
    fn exec(&mut self, c: &ToolCall, prerun: bool, em: &mut Emitter) -> Result<String, AgentError> {
        self.cancelled()?;
        self.last_data = None;
        self.last_error = None;
        if !self.specs.contains_key(c.name.as_str()) {
            self.schema_failures += 1;
            let names: Vec<&str> = self.specs.keys().copied().collect();
            return Ok(format!("Error: unknown tool \"{}\". Available tools: {}.", c.name, names.join(", ")));
        }
        let chip = self.server.running_chip(c);
        let hidden = chip.hidden;
        em.emit(AgentEvent::ToolStarted { call_id: c.id.clone(), tool: c.name.clone(), chip: chip.clone(), args: c.args.clone(), prerun });
        let reply = self.server.call(c);
        let mut text = mcp_text(&reply.result);
        if reply.cached && !prerun {
            self.repeats += 1;
        }
        if let ToolOutcome::Done { data, .. } = &reply.outcome {
            self.last_data = Some(data.clone());
        }
        match reply.outcome {
            ToolOutcome::Done { chip, change, data, .. } => {
                self.finished(c, chip, change, None, Some(data), reply.cached, em);
            }
            ToolOutcome::Failed(err) => {
                self.last_error = Some(err.clone());
                if matches!(err, ToolError::InvalidArgs { .. }) {
                    self.schema_failures += 1;
                }
                if matches!(err, ToolError::Cancelled) {
                    return Err(AgentError::Cancelled);
                }
                let mut chip = chip;
                chip.summary = Some(err.to_string());
                self.finished(c, chip, None, Some(err.to_string()), None, false, em);
                if text.is_empty() {
                    text = format!("Error: {err}");
                }
            }
            ToolOutcome::NeedsConfirmation(op) => {
                let id = op.id.clone();
                em.emit(AgentEvent::ConfirmRequired { id: id.clone(), op: op.clone() });
                // Persist the pending card (the user may take a while).
                let _ = self.agent.sessions().upsert(self.spec.session, em.folder.message().clone());
                let approved = self.wait_confirm(&id)?;
                em.emit(AgentEvent::ConfirmResolved { id, approved });
                if approved {
                    let r2 = self.server.apply_confirmed(&op);
                    text = mcp_text(&r2.result);
                    match r2.outcome {
                        ToolOutcome::Done { chip, change, data, .. } => {
                            self.last_data = Some(data.clone());
                            self.finished(c, chip, change, None, Some(data), false, em);
                        }
                        ToolOutcome::Failed(err) => {
                            self.last_error = Some(err.clone());
                            let mut chip = chip;
                            chip.summary = Some(err.to_string());
                            self.finished(c, chip, None, Some(err.to_string()), None, false, em);
                            if text.is_empty() {
                                text = format!("Error: {err}");
                            }
                        }
                        ToolOutcome::NeedsConfirmation(_) => {
                            self.finished(c, chip, None, Some("confirmation loop".into()), None, false, em);
                            text = "Error: the operation needs another confirmation; ask the user.".into();
                        }
                    }
                } else {
                    self.declined = true;
                    let mut chip = chip;
                    chip.summary = None;
                    self.finished(c, chip, None, Some("declined".into()), None, false, em);
                    text = "The user declined. Nothing was changed.".into();
                }
            }
        }
        let _ = hidden;
        Ok(text)
    }

    #[allow(clippy::too_many_arguments)]
    fn finished(&mut self, c: &ToolCall, chip: sage_tools::Chip, change: Option<ChangeRecord>, error: Option<String>, result: Option<Value>, cached: bool, em: &mut Emitter) {
        if let Some(ch) = &change {
            self.changes.push(ch.clone());
            self.change_labels.push(chip.summary.clone().unwrap_or_else(|| chip.text.clone()));
        }
        em.emit(AgentEvent::ToolFinished { call_id: c.id.clone(), chip, change, error, result, cached });
    }

    fn wait_confirm(&mut self, id: &str) -> Result<bool, AgentError> {
        let started = Instant::now();
        let r = loop {
            if self.spec.cancel.is_cancelled() {
                break Err(AgentError::Cancelled);
            }
            match self.spec.confirm_rx.recv_timeout(Duration::from_millis(50)) {
                Ok((cid, ok)) if cid == id => break Ok(ok),
                Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break Err(AgentError::Cancelled),
            }
        };
        self.paused += started.elapsed();
        r
    }
}

#[derive(Default)]
struct StepOut {
    visible: String,
    reasoning: String,
    calls: Vec<ToolCall>,
    malformed: Option<String>,
    finish: FinishReason,
}

/// Text of an MCP `CallToolResult` (`content[].text`).
fn mcp_text(v: &Value) -> String {
    v.get("content")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|c| c.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"))
        .unwrap_or_default()
}

/// Attachment → pre-run read call (specs/06 §6.2). Quotes travel inside the user message instead.
fn attachment_call(a: &Attachment) -> Option<(String, Value)> {
    match a {
        Attachment::Mention { mention: Mention::Note(p) } => {
            Some(("read".into(), json!({ "path": p.as_str(), "offset_line": 1, "limit_lines": MENTION_READ_LINES })))
        }
        Attachment::Mention { mention: Mention::Folder(p) } => Some(("list".into(), json!({ "path": p.as_str() }))),
        Attachment::Mention { mention: Mention::Tag(t) } => Some(("notes_with_tag".into(), json!({ "tag": t }))),
        Attachment::Quote { .. } => None,
    }
}

/// Summary of older messages (no tools, low temperature).
fn summarize(p: &dyn Provider, input: &str, lang: sage_core::localization::AppLanguage, seed: Option<u64>, cancel: &CancelToken) -> Result<String, AgentError> {
    let req = ProviderRequest {
        messages: vec![ChatMsg::system(prompt::compact_system(lang)), ChatMsg::user(format!("{input}\n\n{}", prompt::COMPACT_INSTRUCTION))],
        tools: Vec::new(),
        tool_choice: ToolChoice::None,
        temperature: 0.3,
        top_p: 0.9,
        max_tokens: 700,
        think: false,
        seed,
        path_candidates: None,
    };
    let mut san = Sanitizer::new();
    let mut text = String::new();
    p.stream(req, cancel, &mut |ev| {
        if let ProviderEvent::Text(t) = ev {
            text.push_str(&san.push(&t));
        }
    })?;
    text.push_str(&san.finish());
    let t = text.trim().to_string();
    if t.is_empty() { Err(AgentError::EmptyAnswer) } else { Ok(t) }
}

/// «/сжать»: summarize everything but the most recent turns now; stored as an assistant message whose
/// only part is the `Summary` marker.
pub(crate) fn compact_now(agent: &Agent, session: SessionId, ws: &WorkspaceState, on: &EventSink, cancel: &CancelToken, answer: MessageId) -> TurnOutcome {
    let mut msg = Message::assistant();
    msg.id = answer;
    let mut em = Emitter { folder: MessageFolder::new(msg), on: on.clone(), first_event: None };
    let t0 = Instant::now();
    let result = (|| -> Result<(EngineRef, TurnStats), AgentError> {
        let s = agent.sessions().load_arc(session).map_err(|e| AgentError::Internal(e.to_string()))?;
        let p = agent.0.providers.current()?;
        let keep = (agent.config().keep_after_compaction * p.caps().context_tokens as f32) as usize;
        let (from, split) = history::compaction_split(&s.messages, keep).ok_or(AgentError::Internal("nothing to compact".into()))?;
        let text = summarize(p.as_ref(), &history::summary_input(&s.messages, from, split), ws.language, agent.config().seed, cancel)?;
        em.emit(AgentEvent::Compacted { compacted: split as u32, text });
        Ok((p.engine(), TurnStats { total_ms: t0.elapsed().as_millis() as u64, steps: 1, ..Default::default() }))
    })();
    let error = match result {
        Ok((engine, stats)) => {
            em.folder.message_mut().engine = Some(engine.clone());
            em.emit(AgentEvent::Done { engine, turn: TurnId::new(), changes: Vec::new(), stats, commit: None });
            let m = em.folder.message().clone();
            // Only the marker is stored (no text, no turn): it is not an answer.
            let mut stored = m.clone();
            stored.turn = None;
            let _ = agent.sessions().append(session, stored);
            None
        }
        Err(e) => {
            em.emit(AgentEvent::Error(e.clone()));
            Some(e)
        }
    };
    TurnOutcome { session: Some(session), message: em.folder.into_message(), error }
}

/// Inline editor action: same selected engine, no tools, sanitized stream (R23).
pub(crate) fn run_inline(agent: &Agent, action: InlineAction, doc: InlineDoc, on: &EventSink, cancel: &CancelToken, answer: MessageId) -> TurnOutcome {
    let t0 = Instant::now();
    let key = AITaskKey::inline(doc.path.clone());
    agent.emit_task(TaskEvent::Started { key: key.clone(), label: doc.path.clone(), route: AITaskRoute::OpenInline { path: doc.path.clone() } });
    let mut msg = Message::assistant();
    msg.id = answer;
    let mut em = Emitter { folder: MessageFolder::new(msg), on: on.clone(), first_event: None };
    let lang = doc.language.unwrap_or(sage_core::localization::AppLanguage::En);
    let result = (|| -> Result<(EngineRef, Option<crate::provider::Usage>), AgentError> {
        let p = agent.0.providers.current()?;
        em.folder.message_mut().engine = Some(p.engine());
        let (system, user) = prompt::inline(action, &doc.selection, &doc.document, &doc.prompt, lang);
        let req = ProviderRequest {
            messages: vec![ChatMsg::system(system), ChatMsg::user(user)],
            tools: Vec::new(),
            tool_choice: ToolChoice::None,
            temperature: agent.config().temperature,
            top_p: 0.95,
            max_tokens: agent.config().max_tokens,
            think: false,
            seed: agent.config().seed,
            path_candidates: None,
        };
        let mut san = Sanitizer::new();
        let f = p.stream(req, cancel, &mut |ev| match ev {
            ProviderEvent::Text(t) => {
                let v = san.push(&t);
                if !v.is_empty() {
                    em.emit(AgentEvent::TextDelta(v));
                }
            }
            ProviderEvent::Reasoning(r) => em.emit(AgentEvent::ReasoningDelta(r)),
            _ => {}
        })?;
        let tail = san.finish();
        if !tail.is_empty() {
            em.emit(AgentEvent::TextDelta(tail));
        }
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        if action.is_answer() && em.folder.message().text.trim().is_empty() {
            return Err(AgentError::EmptyAnswer);
        }
        Ok((p.engine(), f.usage))
    })();
    let error = match result {
        Ok((engine, usage)) => {
            let stats = TurnStats {
                ttft_ms: em.first_event.map(|f| f.duration_since(t0).as_millis() as u64).unwrap_or(0),
                total_ms: t0.elapsed().as_millis() as u64,
                steps: 1,
                tool_calls: 0,
                prefill_tokens: usage.map(|u| u.prompt_tokens - u.reused_tokens.min(u.prompt_tokens)).unwrap_or(0),
                reused_tokens: usage.map(|u| u.reused_tokens).unwrap_or(0),
            };
            em.emit(AgentEvent::Done { engine, turn: TurnId::new(), changes: Vec::new(), stats, commit: None });
            agent.emit_task(TaskEvent::Finished(key));
            None
        }
        Err(e) => {
            em.emit(AgentEvent::Error(e.clone()));
            agent.emit_task(if e == AgentError::Cancelled { TaskEvent::Cancelled(key) } else { TaskEvent::Failed(key) });
            Some(e)
        }
    };
    TurnOutcome { session: None, message: em.folder.into_message(), error }
}

pub(crate) fn context_usage(agent: &Agent, session: SessionId, ws: &WorkspaceState) -> ContextUsage {
    let Ok(p) = agent.0.providers.current() else { return ContextUsage::default() };
    let caps = p.caps();
    let Ok(s) = agent.sessions().load_arc(session) else { return ContextUsage { used: 0, limit: caps.context_tokens } };
    let cfg = agent.config();
    let base = if caps.small_model { prompt::system_small(ws.language) } else { prompt::system_full(ws.language) };
    let ws_tokens = if caps.small_model { cfg.workspace_tokens_small } else { cfg.workspace_tokens_cloud };
    let few = if caps.small_model { tokens::estimate_msgs(&prompt::few_shot()) } else { 0 };
    let used = tokens::estimate(&base) + ws_tokens + few + history::full_tokens(&s.messages);
    ContextUsage { used: used.min(u32::MAX as usize) as u32, limit: caps.context_tokens }
}
