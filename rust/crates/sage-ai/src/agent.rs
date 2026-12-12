//! `Agent`: one per app. Owns the session store, the tool registry, the journal(s) and the provider
//! source; runs each turn on its own worker thread (ARCHITECTURE §5: never on main) and reports
//! `AgentEvent`s through the caller's callback.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak, mpsc};
use std::time::Duration;

use chrono::{DateTime, FixedOffset};
use kit_platform::http::CancelToken;
use sage_core::chat_model::ChatContext;
use sage_core::localization::AppLanguage;
use sage_core::tasks::{AITaskKey, AITaskRoute};
use sage_tools::{Journal, Scope, Selection, ToolRegistry, TurnId};
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, Vault};

use crate::Subscription;
use crate::engine::AiEngine;
use crate::error::AgentError;
use crate::events::AgentEvent;
use crate::prompt::InlineAction;
use crate::provider::ProviderSource;
use crate::sessions::{Attachment, ChangeState, Message, MessageId, Role, SessionId, SessionStore};
use crate::turn::{self, Choice, RunSpec};

#[derive(Clone, Debug)]
pub struct AgentConfig {
    /// `<AS>/<dir>/chats` (session store).
    pub chats_dir: PathBuf,
    /// `<AS>/<dir>/journal` (undo journal). None = no journal (writes still go through the tool layer).
    pub journal_dir: Option<PathBuf>,
    /// Tool calls per turn (R11).
    pub max_tool_calls: u32,
    /// Wall time per turn, excluding time spent waiting for the user's confirmation.
    pub turn_wall_time: Duration,
    /// `sage.ai.temp` (1.1.0 default 0.7): used for answers without tools (inline actions, forced answers).
    pub temperature: f32,
    /// Agent steps run at `min(temperature, step_temperature)` (R18: ≤ 0.3).
    pub step_temperature: f32,
    pub step_top_p: f32,
    /// Output budget per provider call (≥ 2048 whenever write tools are exposed, R14).
    pub max_tokens: u32,
    /// Workspace block budgets (R5).
    pub workspace_tokens_small: usize,
    pub workspace_tokens_cloud: usize,
    /// Compaction trigger (fraction of the engine context, specs/06 §6.5).
    pub compact_at: f32,
    /// Share of the context kept verbatim after compaction.
    pub keep_after_compaction: f32,
    /// Fixed sampling seed (eval reproducibility).
    pub seed: Option<u64>,
}

impl AgentConfig {
    /// Standard layout under an app-support dir (`kit_platform::paths::app_support()` in the app, a temp
    /// dir in tests/eval).
    pub fn new(app_support: &Path) -> AgentConfig {
        AgentConfig {
            chats_dir: app_support.join("chats"),
            journal_dir: Some(app_support.join("journal")),
            max_tool_calls: 16,
            turn_wall_time: Duration::from_secs(180),
            temperature: 0.7,
            step_temperature: 0.3,
            step_top_p: 0.9,
            max_tokens: 4096,
            workspace_tokens_small: 1500,
            workspace_tokens_cloud: 6000,
            compact_at: 0.8,
            keep_after_compaction: 0.4,
            seed: None,
        }
    }
}

/// Where the user is when they press Enter (R4). Cheap to clone (handles).
#[derive(Clone)]
pub struct WorkspaceState {
    pub vault: Vault,
    pub index: SearchIndex,
    /// Current folder ("" = vault root).
    pub cwd: RelPath,
    pub current_note: Option<RelPath>,
    /// Only a selection made in the current note and still fresh (no stale leaks, B2 minor).
    pub selection: Option<Selection>,
    pub scope: Scope,
    pub language: AppLanguage,
    pub sidebar_sort: sage_tools::SortOrder,
    /// None = wall clock (local timezone). Eval pins it.
    pub now: Option<DateTime<FixedOffset>>,
    /// Per-session «allow writes» (R9). false → write tools are not offered.
    pub writes_enabled: bool,
    /// One `Sage · AI · …` commit per answer that changed notes (decision 3: only when git sync is on).
    pub git_commit: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UserInput {
    pub text: String,
    pub attachments: Vec<Attachment>,
}

impl UserInput {
    pub fn text(t: impl Into<String>) -> UserInput {
        UserInput { text: t.into(), attachments: Vec::new() }
    }
}

/// Where «➕ В заметку» puts an answer (at-cursor insertion is the editor bridge's, not the agent's).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoteInsert {
    /// «Добавить в конец» of this note.
    Append(RelPath),
    /// «Создать заметку» in this folder (title = first heading or first line, unique name).
    NewNote { folder: RelPath },
}

/// New-note title from an answer: first heading, else first non-empty line; markdown marks and '/'
/// removed; ≤ 60 chars.
pub fn note_title(markdown: &str) -> String {
    let line = markdown
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with('#'))
        .or_else(|| markdown.lines().map(str::trim).find(|l| !l.is_empty()))
        .unwrap_or("");
    let cleaned: String = line
        .trim_start_matches(['#', '>', '-', '*', ' '])
        .chars()
        .filter(|c| !matches!(c, '*' | '_' | '`' | '[' | ']' | '\\' | ':' | '|'))
        .map(|c| if c == '/' { '-' } else { c })
        .collect();
    let t: String = cleaned.trim().chars().take(60).collect();
    let t = t.trim().trim_end_matches('.').to_string();
    if t.is_empty() { "Sage".into() } else { t }
}

/// Editor inline action input (⌘J; `RealAICoordinator.swift:98-137`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InlineDoc {
    pub selection: String,
    pub document: String,
    pub prompt: String,
    /// Note path (AITaskRegistry `inline:<path>` key).
    pub path: String,
    pub language: Option<AppLanguage>,
}

/// Context meter (specs/06 §6.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextUsage {
    pub used: u32,
    pub limit: u32,
}

/// AITaskRegistry feed (sidebar spinner / «ИИ ответил · Открыть» toast, 1.1.0 rules); the app folds
/// these into `sage_core::tasks::AITaskRegistry` on main.
#[derive(Clone, Debug, PartialEq)]
pub enum TaskEvent {
    Started { key: AITaskKey, label: String, route: AITaskRoute },
    Finished(AITaskKey),
    Failed(AITaskKey),
    /// User stop / chat deleted (`AITaskRegistry.cancel`).
    Cancelled(AITaskKey),
}

/// The final state of a turn (eval / tests: `TurnHandle::wait`).
#[derive(Clone, Debug, PartialEq)]
pub struct TurnOutcome {
    pub session: Option<SessionId>,
    /// The persisted assistant message (inline actions: the generated text in `text`).
    pub message: Message,
    pub error: Option<AgentError>,
}

pub type EventSink = Arc<dyn Fn(AgentEvent) + Send + Sync>;
type TaskListener = Arc<dyn Fn(&TaskEvent) + Send + Sync>;

pub(crate) struct AgentInner {
    pub(crate) cfg: AgentConfig,
    pub(crate) tools: ToolRegistry,
    pub(crate) providers: Arc<dyn ProviderSource>,
    pub(crate) sessions: SessionStore,
    journals: Mutex<HashMap<PathBuf, Journal>>,
    running: Mutex<HashMap<SessionId, TurnHandle>>,
    task_listeners: Mutex<Vec<(u64, TaskListener)>>,
    next_listener: AtomicU64,
}

#[derive(Clone)]
pub struct Agent(pub(crate) Arc<AgentInner>);

impl Agent {
    /// `providers` = the app's engine resolution (EngineStore + models, W10) or `StaticProviders` in
    /// tests/eval. Opens the session store (blocking read of `chats/index.json`; call off main).
    pub fn new(cfg: AgentConfig, tools: ToolRegistry, providers: Arc<dyn ProviderSource>) -> Agent {
        let sessions = SessionStore::open(&cfg.chats_dir);
        Agent(Arc::new(AgentInner {
            cfg,
            tools,
            providers,
            sessions,
            journals: Mutex::new(HashMap::new()),
            running: Mutex::new(HashMap::new()),
            task_listeners: Mutex::new(Vec::new()),
            next_listener: AtomicU64::new(1),
        }))
    }

    pub fn config(&self) -> &AgentConfig {
        &self.0.cfg
    }

    pub fn sessions(&self) -> &SessionStore {
        &self.0.sessions
    }

    pub fn tools(&self) -> &ToolRegistry {
        &self.0.tools
    }

    /// The undo journal of `vault` (opened once per vault root). None when journaling is off.
    pub fn journal(&self, vault: &Vault) -> Option<Journal> {
        let dir = self.0.cfg.journal_dir.as_ref()?;
        let mut j = self.0.journals.lock().unwrap();
        if let Some(x) = j.get(vault.root()) {
            return Some(x.clone());
        }
        match Journal::open(dir, vault.clone()) {
            Ok(x) => {
                j.insert(vault.root().to_path_buf(), x.clone());
                Some(x)
            }
            Err(e) => {
                kit_platform::log::Logger::new("agent").error(&format!("journal unavailable: {e}"));
                None
            }
        }
    }

    /// Send a user message. Emits `Thinking` before returning (same frame as Enter, specs/06 §0);
    /// everything else runs on the turn's worker. A turn already running in this chat is cancelled.
    pub fn send(&self, session: SessionId, input: UserInput, ws: WorkspaceState, on: EventSink) -> TurnHandle {
        on(AgentEvent::Thinking);
        let user = Message::user(input.text.trim(), input.attachments);
        let user_id = user.id;
        if let Err(e) = self.0.sessions.append(session, user) {
            let err = AgentError::Internal(format!("chat not saved: {e}"));
            on(AgentEvent::Error(err.clone()));
            return TurnHandle::failed(Some(session), err);
        }
        self.start(session, user_id, ws, Choice::Current, on)
    }

    /// ↻: drop the answer(s) after the last user message and answer again, with `engine` if given
    /// («▾ regenerate with another engine»). Ask the user about [`Agent::changes_after`] first.
    pub fn regenerate(&self, session: SessionId, engine: Option<AiEngine>, ws: WorkspaceState, on: EventSink) -> TurnHandle {
        on(AgentEvent::Thinking);
        let last_user = self.0.sessions.load_arc(session).ok().and_then(|s| s.messages.iter().rev().find(|m| m.role == Role::User).map(|m| m.id));
        let Some(user_id) = last_user else {
            let err = AgentError::Internal("nothing to regenerate".into());
            on(AgentEvent::Error(err.clone()));
            return TurnHandle::failed(Some(session), err);
        };
        self.0.sessions.truncate_after(session, user_id);
        self.start(session, user_id, ws, engine.map(Choice::Engine).unwrap_or(Choice::Current), on)
    }

    /// ✎ edit & resend: drop `msg` (a user message) and everything after it, then send `text` with the
    /// original attachments. No branches in 2.0 (specs/06 §7).
    pub fn edit_and_resend(&self, session: SessionId, msg: MessageId, text: String, ws: WorkspaceState, on: EventSink) -> TurnHandle {
        let attachments = self
            .0
            .sessions
            .load_arc(session)
            .ok()
            .and_then(|s| s.messages.iter().find(|m| m.id == msg).map(|m| m.attachments.clone()))
            .unwrap_or_default();
        self.cancel_running(session);
        self.0.sessions.truncate_from(session, msg);
        self.send(session, UserInput { text, attachments }, ws, on)
    }

    /// Turns after `msg` that applied changes still in place — «Отменить изменения прошлого ответа?»
    /// before regenerate / edit & resend.
    pub fn changes_after(&self, session: SessionId, msg: MessageId) -> Vec<TurnId> {
        let Ok(s) = self.0.sessions.load_arc(session) else { return Vec::new() };
        let Some(i) = s.message_index(msg) else { return Vec::new() };
        s.messages[i..]
            .iter()
            .filter(|m| m.applied_changes().next().is_some())
            .filter_map(|m| m.turn.clone())
            .collect()
    }

    /// Undo whole turns (newest first). Returns the restored paths; stops at the first refusal.
    pub fn undo_turns(&self, vault: &Vault, turns: &[TurnId]) -> Result<Vec<RelPath>, sage_tools::UndoError> {
        let Some(j) = self.journal(vault) else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        for t in turns.iter().rev() {
            out.extend(j.undo_turn(t)?);
        }
        Ok(out)
    }

    /// Change card «Отменить» (`Journal::undo_change`): restores the bytes and marks the card `Undone`, or
    /// `UndoRefused(reason)` when the file changed after the AI write. Blocking; call on a worker.
    pub fn undo_change(&self, vault: &Vault, session: SessionId, msg: MessageId, change: &sage_tools::ChangeId) -> Result<(), String> {
        let Some(j) = self.journal(vault) else { return Err("journal unavailable".into()) };
        let (state, result) = match j.undo_change(change) {
            Ok(()) => (ChangeState::Undone, Ok(())),
            Err(e) => (ChangeState::UndoRefused { reason: e.to_string() }, Err(e.to_string())),
        };
        self.set_change_state(session, msg, change, state);
        result
    }

    /// Change card «Принять» (collapses the card; nothing on disk changes).
    pub fn accept_change(&self, session: SessionId, msg: MessageId, change: &sage_tools::ChangeId) {
        self.set_change_state(session, msg, change, ChangeState::Accepted);
    }

    /// Answer footer «Отменить все изменения ответа» (Cursor-style checkpoint: files revert, messages stay).
    pub fn undo_answer(&self, vault: &Vault, session: SessionId, msg: MessageId) -> Result<Vec<RelPath>, String> {
        let s = self.0.sessions.load_arc(session).map_err(|e| e.to_string())?;
        let m = s.messages.iter().find(|m| m.id == msg).ok_or("message not found")?;
        let Some(turn) = m.turn.clone() else { return Ok(Vec::new()) };
        let ids: Vec<sage_tools::ChangeId> = m.applied_changes().map(|c| c.id.clone()).collect();
        let Some(j) = self.journal(vault) else { return Err("journal unavailable".into()) };
        match j.undo_turn(&turn) {
            Ok(paths) => {
                for id in &ids {
                    self.set_change_state(session, msg, id, ChangeState::Undone);
                }
                Ok(paths)
            }
            Err(e) => Err(e.to_string()),
        }
    }

    fn set_change_state(&self, session: SessionId, msg: MessageId, change: &sage_tools::ChangeId, state: ChangeState) {
        let _ = self.0.sessions.update_message(session, msg, |m| {
            crate::events::set_change_state(m, change, state);
        });
    }

    /// «➕ В заметку ▾» / «/заметка» (specs/06 §7): the answer's markdown goes through the tool layer
    /// (`append` / `create_note`) so it lands in the undo journal; the change card is added to the
    /// answer. Blocking; call on a worker. Errors are the tool's model-facing message.
    pub fn insert_into_note(&self, session: SessionId, msg: MessageId, how: NoteInsert, ws: &WorkspaceState) -> Result<sage_tools::ChangeRecord, String> {
        let s = self.0.sessions.load_arc(session).map_err(|e| e.to_string())?;
        let m = s.messages.iter().find(|m| m.id == msg).ok_or("message not found")?;
        let text = m.text.trim().to_string();
        if text.is_empty() {
            return Err("empty answer".into());
        }
        let turn = TurnId::new();
        let server = turn::bind_server(self, ws, ws.language, turn.clone(), session, &CancelToken::new());
        let call = match how {
            NoteInsert::Append(path) => sage_tools::ToolCall::new("insert", "append", serde_json::json!({ "path": path.as_str(), "content": text })),
            NoteInsert::NewNote { folder } => {
                let title = note_title(&text);
                let path = if folder.as_str().is_empty() { format!("{title}.md") } else { format!("{}/{title}.md", folder.as_str()) };
                sage_tools::ToolCall::new("insert", "create_note", serde_json::json!({ "path": path, "content": text, "unique": true }))
            }
        };
        let reply = server.call(&call);
        match reply.outcome {
            sage_tools::ToolOutcome::Done { change: Some(change), .. } => {
                let c = change.clone();
                let _ = self.0.sessions.update_message(session, msg, move |m| {
                    m.parts.push(crate::sessions::Part::Change { change: c, state: ChangeState::Applied });
                });
                Ok(change)
            }
            sage_tools::ToolOutcome::Done { .. } => Err("nothing changed".into()),
            sage_tools::ToolOutcome::Failed(e) => Err(e.to_string()),
            sage_tools::ToolOutcome::NeedsConfirmation(_) => Err(turn::result_text(&reply.result)),
        }
    }

    /// «/сжать»: summarize the older part of the chat now.
    pub fn compact(&self, session: SessionId, ws: WorkspaceState, on: EventSink) -> TurnHandle {
        let handle = TurnHandle::new(Some(session), Arc::downgrade(&self.0));
        let spec = handle.arm(None);
        let answer = handle.answer_id();
        let agent = self.clone();
        let h = handle.clone();
        std::thread::Builder::new()
            .name("sage-agent-compact".into())
            .spawn(move || {
                let out = turn::compact_now(&agent, session, &ws, &on, &spec.0, answer);
                h.finish(out);
            })
            .expect("spawn compaction");
        handle
    }

    /// Inline editor action (⌘J) on the selected engine, no tools (R23).
    pub fn inline(&self, action: InlineAction, doc: InlineDoc, on: EventSink) -> TurnHandle {
        on(AgentEvent::Thinking);
        let handle = TurnHandle::new(None, Arc::downgrade(&self.0));
        let (cancel, _confirm) = handle.arm(None);
        let answer = handle.answer_id();
        let agent = self.clone();
        let h = handle.clone();
        std::thread::Builder::new()
            .name("sage-agent-inline".into())
            .spawn(move || {
                let out = turn::run_inline(&agent, action, doc, &on, &cancel, answer);
                h.finish(out);
            })
            .expect("spawn inline");
        handle
    }

    /// Context meter for the chat with the currently selected engine.
    pub fn context_usage(&self, session: SessionId, ws: &WorkspaceState) -> ContextUsage {
        turn::context_usage(self, session, ws)
    }

    /// Headless convenience (eval, tests): send and wait for the end of the turn, auto-answering
    /// confirmations with `approve`.
    pub fn run_turn_blocking(&self, session: SessionId, input: UserInput, ws: WorkspaceState, approve: bool, on: EventSink) -> TurnOutcome {
        let slot: Arc<Mutex<Option<TurnHandle>>> = Arc::new(Mutex::new(None));
        let pending: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let (s2, p2) = (slot.clone(), pending.clone());
        let sink: EventSink = Arc::new(move |ev: AgentEvent| {
            if let AgentEvent::ConfirmRequired { id, .. } = &ev {
                match s2.lock().unwrap().as_ref() {
                    Some(h) => h.confirm(id, approve),
                    None => p2.lock().unwrap().push(id.clone()),
                }
            }
            on(ev);
        });
        let h = self.send(session, input, ws, sink);
        *slot.lock().unwrap() = Some(h.clone());
        for id in pending.lock().unwrap().drain(..) {
            h.confirm(&id, approve);
        }
        h.wait()
    }

    pub fn subscribe_tasks(&self, f: Arc<dyn Fn(&TaskEvent) + Send + Sync>) -> Subscription {
        let id = self.0.next_listener.fetch_add(1, Ordering::Relaxed);
        self.0.task_listeners.lock().unwrap().push((id, f));
        let weak = Arc::downgrade(&self.0);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.task_listeners.lock().unwrap().retain(|(i, _)| *i != id);
            }
        })
    }

    /// Stop the running turn of a chat (chat deleted, vault switched).
    pub fn cancel_running(&self, session: SessionId) {
        let h = self.0.running.lock().unwrap().remove(&session);
        if let Some(h) = h {
            h.cancel();
        }
    }

    pub(crate) fn emit_task(&self, e: TaskEvent) {
        let ls: Vec<TaskListener> = self.0.task_listeners.lock().unwrap().iter().map(|(_, f)| f.clone()).collect();
        for f in ls {
            f(&e);
        }
    }

    pub(crate) fn task_key(ctx: &ChatContext) -> AITaskKey {
        AITaskKey::chat(ctx.clone())
    }

    fn start(&self, session: SessionId, user_msg: MessageId, ws: WorkspaceState, choice: Choice, on: EventSink) -> TurnHandle {
        self.cancel_running(session);
        let handle = TurnHandle::new(Some(session), Arc::downgrade(&self.0));
        self.0.running.lock().unwrap().insert(session, handle.clone());
        handle.spawn_run(self.clone(), user_msg, ws, choice, on);
        handle
    }

    pub(crate) fn turn_ended(&self, session: SessionId, h: &TurnHandle) {
        let mut r = self.0.running.lock().unwrap();
        if r.get(&session).is_some_and(|x| Arc::ptr_eq(&x.0, &h.0)) {
            r.remove(&session);
        }
    }
}

struct RunState {
    cancel: CancelToken,
    confirm_tx: Option<mpsc::Sender<(String, bool)>>,
    finished: bool,
    outcome: Option<TurnOutcome>,
    /// Inputs to re-run the turn with the local engine («Ответить локально»).
    retry: Option<(MessageId, WorkspaceState, EventSink)>,
    /// The user message being answered and the preallocated id of the answer (the UI's streaming
    /// bubble uses it, so its fold and the persisted message share one id).
    user: Option<MessageId>,
    answer: MessageId,
}

struct HandleInner {
    session: Option<SessionId>,
    agent: Weak<AgentInner>,
    state: Mutex<RunState>,
    cv: Condvar,
}

/// Control of one running (or finished) turn.
#[derive(Clone)]
pub struct TurnHandle(Arc<HandleInner>);

impl TurnHandle {
    fn new(session: Option<SessionId>, agent: Weak<AgentInner>) -> TurnHandle {
        TurnHandle(Arc::new(HandleInner {
            session,
            agent,
            state: Mutex::new(RunState {
                cancel: CancelToken::new(),
                confirm_tx: None,
                finished: false,
                outcome: None,
                retry: None,
                user: None,
                answer: MessageId::new(),
            }),
            cv: Condvar::new(),
        }))
    }

    fn failed(session: Option<SessionId>, e: AgentError) -> TurnHandle {
        let h = TurnHandle::new(session, Weak::new());
        let mut msg = Message::assistant();
        msg.parts.push(crate::sessions::Part::Error { error: e.clone(), details: e.detail().map(str::to_string) });
        h.finish(TurnOutcome { session, message: msg, error: Some(e) });
        h
    }

    /// Fresh cancel token + confirmation channel for a (re)run.
    fn arm(&self, retry: Option<(MessageId, WorkspaceState, EventSink)>) -> (CancelToken, mpsc::Receiver<(String, bool)>) {
        let (tx, rx) = mpsc::channel();
        let mut st = self.0.state.lock().unwrap();
        st.cancel = CancelToken::new();
        st.confirm_tx = Some(tx);
        st.finished = false;
        st.outcome = None;
        st.user = retry.as_ref().map(|r| r.0);
        st.answer = MessageId::new();
        st.retry = retry;
        (st.cancel.clone(), rx)
    }

    /// Id the answer of the current (re)run is streamed and persisted under.
    pub fn answer_id(&self) -> MessageId {
        self.0.state.lock().unwrap().answer
    }

    /// The user message this turn answers (None for inline actions / compaction).
    pub fn user_id(&self) -> Option<MessageId> {
        self.0.state.lock().unwrap().user
    }

    fn spawn_run(&self, agent: Agent, user_msg: MessageId, ws: WorkspaceState, choice: Choice, on: EventSink) {
        let session = self.0.session.expect("chat turn has a session");
        let (cancel, confirm_rx) = self.arm(Some((user_msg, ws.clone(), on.clone())));
        let answer_id = self.answer_id();
        let h = self.clone();
        std::thread::Builder::new()
            .name("sage-agent-turn".into())
            .spawn(move || {
                let spec = RunSpec { session, user_msg, answer_id, ws, choice, on, cancel, confirm_rx };
                let out = turn::run(&agent, spec);
                agent.turn_ended(session, &h);
                h.finish(out);
            })
            .expect("spawn agent turn");
    }

    fn finish(&self, out: TurnOutcome) {
        let mut st = self.0.state.lock().unwrap();
        st.finished = true;
        st.confirm_tx = None;
        st.outcome = Some(out);
        self.0.cv.notify_all();
    }

    pub fn session(&self) -> Option<SessionId> {
        self.0.session
    }

    /// Stop: the partial answer is kept with «Остановлено»; never falls back to another engine.
    pub fn cancel(&self) {
        self.0.state.lock().unwrap().cancel.cancel();
    }

    /// Answer a `ConfirmRequired` (Esc = Отмена = `approve: false`).
    pub fn confirm(&self, id: &str, approve: bool) {
        if let Some(tx) = &self.0.state.lock().unwrap().confirm_tx {
            let _ = tx.send((id.to_string(), approve));
        }
    }

    /// After a cloud error: answer the same message with the local engine (decision 6; never automatic).
    /// No-op unless the turn ended with a cloud error.
    pub fn answer_locally(&self) {
        let (retry, failed) = {
            let st = self.0.state.lock().unwrap();
            let cloud_err = st.outcome.as_ref().and_then(|o| o.error.as_ref()).is_some_and(|e| e.cloud().is_some());
            if !st.finished || !cloud_err {
                return;
            }
            (st.retry.clone(), st.outcome.as_ref().and_then(|o| o.message.engine.clone()))
        };
        let (Some((user_msg, ws, on)), Some(agent)) = (retry, self.0.agent.upgrade()) else { return };
        let agent = Agent(agent);
        let session = self.0.session.expect("chat turn");
        // The failed answer (error card) is replaced unless it already changed notes.
        let keep = agent.0.sessions.load_arc(session).ok().is_some_and(|s| {
            s.messages.iter().skip_while(|m| m.id != user_msg).skip(1).any(|m| m.applied_changes().next().is_some())
        });
        if !keep {
            agent.0.sessions.truncate_after(session, user_msg);
        }
        on(AgentEvent::Thinking);
        agent.cancel_running(session);
        agent.0.running.lock().unwrap().insert(session, self.clone());
        self.spawn_run(agent, user_msg, ws, Choice::Local { instead_of: failed }, on);
    }

    pub fn is_finished(&self) -> bool {
        self.0.state.lock().unwrap().finished
    }

    /// Blocks until the turn ends.
    pub fn wait(&self) -> TurnOutcome {
        let mut st = self.0.state.lock().unwrap();
        while !st.finished {
            st = self.0.cv.wait(st).unwrap();
        }
        st.outcome.clone().expect("finished turn has an outcome")
    }

    /// `wait` with a timeout (None = still running).
    pub fn wait_timeout(&self, d: Duration) -> Option<TurnOutcome> {
        let st = self.0.state.lock().unwrap();
        let (st, _) = self.0.cv.wait_timeout_while(st, d, |s| !s.finished).unwrap();
        st.outcome.clone()
    }
}
